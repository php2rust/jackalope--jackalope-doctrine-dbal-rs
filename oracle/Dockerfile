# The PHP oracle: the PHP version the recorded vectors come from. Recording
# and comparison only; never deployed.
FROM php:8.4.27-cli-bookworm

# SQLite is in the image. The other databases of upstream:
RUN apt-get update \
    && apt-get install -y --no-install-recommends libpq-dev unzip \
    && docker-php-ext-install bcmath pdo_mysql pdo_pgsql \
    && rm -rf /var/lib/apt/lists/*

# The versions of the ports of doctrine/dbal and symfony/cache.
COPY --from=composer:2 /usr/bin/composer /usr/bin/composer
RUN mkdir /opt/oracle && cd /opt/oracle \
    && composer require --no-interaction --no-progress \
        doctrine/dbal:4.6.0 psr/log:^3 symfony/cache:^8.0

# /work is this repository (read-only); recorders load the packages
# from /work/upstream (scripts/fetch-upstream.sh).
WORKDIR /work
ENTRYPOINT ["php", "-d", "display_errors=stderr"]
