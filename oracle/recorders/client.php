<?php
// Records what jackalope/jackalope-doctrine-dbal answers for
// tests/scenarios_test.rs, on SQLite in memory.
//
// A scenario is a list of steps: "variable = target.method" and the
// arguments. An argument "$name" is a variable. After each step the
// recorder writes the answer and the statements that the database got.

require '/opt/oracle/vendor/autoload.php';

const SOURCES = [
    '/work/upstream/phpcr/phpcr/src/',
    '/work/upstream/phpcr/phpcr-utils/src/',
    '/work/upstream/jackalope/jackalope/src/',
    '/work/upstream/jackalope/jackalope-doctrine-dbal/src/',
];

spl_autoload_register(static function (string $class): void {
    foreach (SOURCES as $source) {
        $file = $source.str_replace('\\', '/', $class).'.php';
        if (is_file($file)) {
            require $file;

            return;
        }
    }
});
require '/work/upstream/jackalope/jackalope-doctrine-dbal/src/dbal2_compat.php';

date_default_timezone_set('UTC');
error_reporting(\E_ALL & ~\E_WARNING & ~\E_DEPRECATED & ~\E_NOTICE);

use Doctrine\DBAL\Configuration;
use Doctrine\DBAL\Connection;
use Doctrine\DBAL\Driver\PDO\SQLite\Driver as SQLiteDriver;
use Doctrine\DBAL\DriverManager;
use Doctrine\DBAL\Logging\Middleware;
use Doctrine\DBAL\Platforms\AbstractPlatform;
use Doctrine\DBAL\Platforms\MySQLPlatform;
use Doctrine\DBAL\Platforms\OraclePlatform;
use Doctrine\DBAL\Platforms\PostgreSQLPlatform;
use Doctrine\DBAL\Platforms\SQLitePlatform;
use Jackalope\Factory;
use Jackalope\NodeType\NodeTypeManager;
use Jackalope\Observation\Event;
use Jackalope\Repository;
use Jackalope\Transport\DoctrineDBAL\CachedClient;
use Jackalope\Transport\DoctrineDBAL\Client;
use Jackalope\Transport\DoctrineDBAL\LoggingClient;
use Jackalope\Transport\DoctrineDBAL\Query\QOMWalker;
use Jackalope\Transport\DoctrineDBAL\RepositorySchema;
use Jackalope\Transport\Logging\LoggerInterface as CallLogger;
use PHPCR\ItemInterface;
use PHPCR\ItemVisitorInterface;
use PHPCR\Lock\LockInterface;
use PHPCR\NodeInterface;
use PHPCR\NodeType\ItemDefinitionInterface;
use PHPCR\NodeType\NodeTypeDefinitionInterface;
use PHPCR\Observation\EventJournalInterface;
use PHPCR\PropertyInterface;
use PHPCR\Query\QueryInterface;
use PHPCR\Query\RowInterface;
use PHPCR\SimpleCredentials;
use PHPCR\Util\QOM\Sql2ToQomQueryConverter;
use Psr\Log\AbstractLogger;
use Psr\SimpleCache\CacheInterface;

const TEXT = JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_LINE_TERMINATORS | JSON_INVALID_UTF8_SUBSTITUTE;

function stream(string $text)
{
    $stream = fopen('php://memory', 'rwb+');
    fwrite($stream, $text);
    rewind($stream);

    return $stream;
}

/** Whether the value is a list of items, and not one of the objects. */
function is_items(mixed $value): bool
{
    return $value instanceof ArrayObject
        || $value instanceof Iterator && !$value instanceof RowInterface && !$value instanceof EventJournalInterface;
}

function item_path(ItemInterface $item): string
{
    try {
        return $item->getPath();
    } catch (Throwable $e) {
        return '!'.$e::class;
    }
}

function show(mixed $value): string
{
    return match (true) {
        null === $value => 'null',
        is_bool($value), is_float($value) => strtolower(var_export($value, true)),
        is_int($value) => (string) $value,
        is_string($value) => json_encode($value, TEXT),
        is_resource($value) => show_stream($value),
        is_array($value) => show_array($value),
        $value instanceof Texts => '['.implode(', ', $value->texts).']',
        $value instanceof stdClass => show_array((array) $value),
        $value instanceof DateTimeInterface => 'Date('.$value->format('Y-m-d\TH:i:s.vP').')',
        $value instanceof NodeInterface => 'Node('.item_path($value).')',
        $value instanceof PropertyInterface => 'Property('.item_path($value).')',
        $value instanceof NodeTypeDefinitionInterface => 'NodeType('.$value->getName().')',
        $value instanceof ItemDefinitionInterface => 'Definition('.$value->getName().')',
        $value instanceof LockInterface => 'Lock('.$value->getLockToken().')',
        $value instanceof QueryInterface => 'Query('.$value->getStatement().')',
        $value instanceof RowInterface => 'Row('.show($value->getValues()).')',
        $value instanceof Event => 'Event('.show([
            $value->getType(), $value->getPath(), $value->getUserID(), $value->getIdentifier(),
            $value->getInfo(), $value->getUserData(), $value->getDate(),
        ]).')',
        default => 'Object',
    };
}

/** The content; the position stays, because the database reads from it. */
function show_stream(mixed $stream): string
{
    $position = ftell($stream);
    $content = stream_get_contents($stream, -1, 0);
    fseek($stream, $position);

    return 'Stream('.show($content).')';
}

function show_array(array $values): string
{
    // An iterator with numbers as keys can have gaps in them.
    if (array_filter(array_keys($values), 'is_int') === array_keys($values)) {
        return '['.implode(', ', array_map('show', $values)).']';
    }
    $parts = [];
    foreach ($values as $key => $value) {
        $parts[] = "$key: ".show($value);
    }

    return '{'.implode(', ', $parts).'}';
}

/** Visits the items and lists their paths. */
final class PathVisitor implements ItemVisitorInterface
{
    public array $paths = [];

    public function visit(ItemInterface $item): void
    {
        $this->paths[] = $item->getPath();
    }
}

/** Texts that are ready. */
final class Texts
{
    public function __construct(public array $texts)
    {
    }
}

/** The statements and the calls of a step. */
final class Log extends AbstractLogger implements CallLogger
{
    public array $lines = [];

    public function log($level, string|Stringable $message, array $context = []): void
    {
        if (!isset($context['sql'])) {
            $this->lines[] = $message;

            return;
        }
        // An id is a number or a text with digits.
        $parameters = array_map(
            static fn (mixed $value) => is_string($value) && ctype_digit($value) ? (int) $value : $value,
            $context['params'] ?? []
        );
        $parameters = $parameters ? ' '.show_array($parameters) : '';
        $this->lines[] = trim(preg_replace('/\s+/', ' ', $context['sql'])).$parameters;
    }

    public function startCall($method, ?array $params = null, ?array $env = null): void
    {
        $show = static fn (?array $values) => null === $values ? 'null' : show_array(array_map(
            static fn (mixed $value) => $value instanceof QueryInterface
                ? ['statement' => $value->getStatement(), 'language' => $value->getLanguage()]
                : $value,
            $values
        ));
        if ('getNodes' === $method) {
            // Jackalope has the paths also as keys.
            $params[0] = array_values($params[0]);
        }
        $this->lines[] = "start $method ".$show($params).' '.$show($env);
    }

    public function stopCall(): void
    {
        $this->lines[] = 'stop';
    }
}

/** A cache in memory that logs its keys. */
final class LoggedCache implements CacheInterface
{
    private array $values = [];

    public function __construct(private string $name, private Log $log)
    {
    }

    public function get(string $key, mixed $default = null): mixed
    {
        $this->log->lines[] = "$this->name get $key ".(isset($this->values[$key]) ? 'hit' : 'miss');

        return isset($this->values[$key]) ? unserialize($this->values[$key]) : $default;
    }

    public function set(string $key, mixed $value, null|int|DateInterval $ttl = null): bool
    {
        $this->log->lines[] = "$this->name set $key";
        $this->values[$key] = serialize($value);

        return true;
    }

    public function delete(string $key): bool
    {
        $this->log->lines[] = "$this->name delete $key";
        unset($this->values[$key]);

        return true;
    }

    public function clear(): bool
    {
        $this->log->lines[] = "$this->name clear";
        $this->values = [];

        return true;
    }

    public function has(string $key): bool
    {
        return isset($this->values[$key]);
    }

    public function getMultiple(iterable $keys, mixed $default = null): iterable
    {
        throw new LogicException();
    }

    public function setMultiple(iterable $values, null|int|DateInterval $ttl = null): bool
    {
        throw new LogicException();
    }

    public function deleteMultiple(iterable $keys): bool
    {
        throw new LogicException();
    }
}

/** A connection for the SQL of a platform, without a server. */
final class PlatformConnection extends Connection
{
    public function __construct(private AbstractPlatform $wanted)
    {
        parent::__construct([], new SQLiteDriver());
    }

    public function getDatabasePlatform(): AbstractPlatform
    {
        return $this->wanted;
    }

    public function quote(string $value): string
    {
        return "'".str_replace("'", "''", $value)."'";
    }
}

/** The data of a node type in one line. */
function show_node_type(array $type): string
{
    $flags = static fn (array $data, array $names) => array_values(array_filter($names, static fn ($name) => (bool) ($data[$name] ?? false)));
    $item = ['isAutoCreated', 'isMandatory', 'isProtected'];
    $properties = array_map(static fn (array $p) => show([
        $p['name'] ?? null, $p['declaringNodeType'] ?? null, (int) ($p['onParentVersion'] ?? 0), $p['requiredType'] ?? 0,
        $flags($p, [...$item, 'multiple', 'fullTextSearchable', 'queryOrderable']),
        array_values($p['valueConstraints'] ?? []), array_values($p['availableQueryOperators'] ?? []), array_values($p['defaultValues'] ?? []),
    ]), $type['declaredPropertyDefinitions']);
    $nodes = array_map(static fn (array $n) => show([
        $n['name'] ?? null, $n['declaringNodeType'] ?? null, (int) ($n['onParentVersion'] ?? 0),
        $flags($n, [...$item, 'allowsSameNameSiblings']),
        $n['defaultPrimaryTypeName'] ?? null, $n['requiredPrimaryTypeNames'] ?? null,
    ]), $type['declaredNodeDefinitions']);

    return show([
        $type['name'], $flags($type, ['isAbstract', 'isMixin', 'isQueryable', 'hasOrderableChildNodes']),
        $type['primaryItemName'] ?? null, array_values($type['declaredSuperTypeNames']),
    ]).' '.implode(' ', $properties).' | '.implode(' ', $nodes);
}

final class Scenario
{
    private Connection $connection;
    private Client $client;
    private Client|LoggingClient $transport;
    private Log $log;
    private Repository $repository;
    private array $variables = [];
    private array $ids = [];

    public function __construct(array $options)
    {
        $this->log = new Log();
        $configuration = new Configuration();
        $configuration->setMiddlewares([new Middleware($this->log)]);
        $this->connection = DriverManager::getConnection(['driver' => 'pdo_sqlite', 'memory' => true], $configuration);
        (new RepositorySchema([], $this->connection))->reset();

        $factory = new Factory();
        if ($caches = $options['caches'] ?? []) {
            $caches = array_combine($caches, array_map(fn (string $name) => new LoggedCache($name, $this->log), $caches));
            $this->client = new CachedClient($factory, $this->connection, $caches);
        } else {
            $this->client = new Client($factory, $this->connection);
        }
        $this->client->createWorkspace('default');
        $this->client->createWorkspace('other');
        $this->transport = $this->client;
        if ($options['logger'] ?? false) {
            $this->transport = new LoggingClient($factory, $this->client, $this->log);
        }
        unset($options['caches'], $options['logger']);
        $this->repository = new Repository($factory, $this->transport, $options);
        $this->variables['repository'] = $this->repository;
        $this->login('session', 'admin', null);
    }

    private function login(string $name, string $user, ?string $workspace): void
    {
        $credentials = new SimpleCredentials($user, 'password');
        $credentials->setAttribute('color', 'blue');
        $session = $this->repository->login($credentials, $workspace);
        $this->variables[$name] = $session;
        $this->variables['workspace'] = $session->getWorkspace();
    }

    private function argument(mixed $argument): mixed
    {
        if (is_string($argument) && str_starts_with($argument, '$')) {
            return $this->variables[substr($argument, 1)];
        }
        if (!is_array($argument)) {
            return $argument;
        }
        if (isset($argument['strings'])) {
            return $argument['strings'];
        }
        if (isset($argument['date'])) {
            return new DateTime($argument['date']);
        }
        if (isset($argument['stream'])) {
            return stream($argument['stream']);
        }
        if (isset($argument['file'])) {
            file_put_contents('/tmp/import.xml', $argument['file']);

            return '/tmp/import.xml';
        }

        return array_map($this->argument(...), $argument);
    }

    private function call(string $target, string $method, array $arguments): mixed
    {
        switch ("$target.$method") {
            case 'new.session':
                $this->login(...$arguments);

                return null;
            case 'new.stream':
                return $arguments[0];
            case 'transport.setUuidGenerator':
                $this->client->setUuidGenerator(static fn () => $arguments[0]);

                return null;
            case 'transport.getNodeTypes':
                return new Texts(array_map(show_node_type(...), array_values($this->transport->getNodeTypes(...$arguments))));
            case 'sql.query':
                return $this->client->getConnection()->fetchAllNumeric(...$arguments);
            case 'db.dump':
                $dump = [];
                foreach ([
                    'namespaces' => 'prefix, uri',
                    'workspaces' => 'name',
                    'nodes' => 'workspace_name, path, parent, local_name, namespace, identifier, type, props, numerical_props, depth, sort_order',
                    'internal_index_types' => 'type, node_id',
                    'binarydata' => 'node_id, property_name, workspace_name, idx, data',
                    'nodes_references' => 'source_id, source_property_name, target_id',
                    'nodes_weakreferences' => 'source_id, source_property_name, target_id',
                    'type_nodes' => 'name, supertypes, is_abstract, is_mixin, queryable, orderable_child_nodes, primary_item',
                    'type_props' => 'node_type_id, name, protected, auto_created, mandatory, on_parent_version, multiple, fulltext_searchable, query_orderable, required_type, query_operators, default_value',
                    'type_childs' => 'node_type_id, name, protected, auto_created, mandatory, on_parent_version, primary_types, default_type',
                ] as $table => $columns) {
                    foreach ($this->connection->fetchAllNumeric("SELECT $columns FROM phpcr_$table ORDER BY $columns") as $row) {
                        $dump[] = "$table ".show($row);
                    }
                }

                return $dump;
            case 'walker.sql':
                [$name, $statement, $limit, $offset] = $arguments + [2 => null, 3 => null];
                $platform = match ($name) {
                    'mysql' => new MySQLPlatform(),
                    'postgresql' => new PostgreSQLPlatform(),
                    'sqlite' => new SQLitePlatform(),
                    'oracle' => new OraclePlatform(),
                };
                $workspace = $this->variables['session']->getWorkspace();
                $query = (new Sql2ToQomQueryConverter($workspace->getQueryManager()->getQOMFactory()))->parse($statement);
                if (null !== $limit) {
                    $query->setLimit($limit);
                }
                if (null !== $offset) {
                    $query->setOffset($offset);
                }
                $walker = new QOMWalker($workspace->getNodeTypeManager(), new PlatformConnection($platform), $this->client->getNamespaces());
                [$selectors, $aliases, $sql] = $walker->walkQOMQuery($query);

                return [array_map(static fn ($selector) => $selector->getSelectorName(), $selectors), $aliases, $sql];
        }
        if ('transport' === $target) {
            return $this->transport->$method(...$arguments);
        }
        $object = $this->variables[$target];
        if (is_resource($object)) {
            return stream_get_contents($object, -1, 0);
        }
        if (is_array($object)) {
            return array_values($object)[(int) $method];
        }
        if ('accept' === $method) {
            $visitor = new PathVisitor();
            $object->accept($visitor);

            return $visitor->paths;
        }
        if ('iterate' === $method) {
            return iterator_to_array($object);
        }

        return $object->$method(...$arguments);
    }

    /** The same text for each run. */
    private function normal(string $text): string
    {
        $text = preg_replace('/20(2[4-9]|[3-9]\d)-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?([+-]\d\d:\d\d|Z)/', 'NOW', $text);
        $text = preg_replace('/\b(my:hint|my:|jcr:)\d+/', '$1RANDOM', $text);
        $text = preg_replace("/token '[0-9a-f]{32}'/", 'TOKEN', $text);
        $text = str_replace('/tmp/import.xml', 'FILE', $text);

        return preg_replace_callback(
            '/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/',
            fn (array $match) => 'uuid'.($this->ids[$match[0]] ??= count($this->ids) + 1),
            $text
        );
    }

    public function step(string $command, array $arguments): array
    {
        [$variable, $call] = str_contains($command, ' = ') ? explode(' = ', $command) : [null, $command];
        [$target, $method] = explode('.', $call);
        $this->log->lines = [];
        try {
            $value = $this->call($target, $method, array_map($this->argument(...), $arguments));
            if (is_items($value)) {
                $value = iterator_to_array($value);
            }
            if (null !== $variable) {
                $this->variables[$variable] = $value;
            }
            $answer = show($value);
        } catch (Throwable $e) {
            $answer = 'throws '.$e::class.': '.$e->getMessage();
        }

        return [
            'step' => $command,
            'arguments' => $arguments,
            'answer' => $this->normal($answer),
            'log' => array_map($this->normal(...), $this->log->lines),
        ];
    }
}

$out = [];
foreach (require __DIR__.'/lib/scenarios.php' as $name => $steps) {
    $options = [];
    if (is_array($steps['options'] ?? null)) {
        $options = $steps['options'];
        unset($steps['options']);
    }
    $scenario = new Scenario($options);
    $out[$name] = ['options' => (object) $options, 'steps' => []];
    foreach ($steps as $step) {
        $command = array_shift($step);
        $out[$name]['steps'][] = $scenario->step($command, $step);
    }
}
echo json_encode($out, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_PRESERVE_ZERO_FRACTION | JSON_THROW_ON_ERROR), "\n";
