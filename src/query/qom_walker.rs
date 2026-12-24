//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Query/QOMWalker.php

use std::fmt::Write as _;
use std::sync::Arc;
use std::{fmt, iter};

use indexmap::IndexMap;
use php2rs_compatibility_tools::value::datetime::{DateTime, TimeZone};
use php2rs_compatibility_tools::value::{Thrown, Value};
use php2rs_doctrine_dbal::Connection;
use php2rs_doctrine_dbal::platforms::SharedPlatform;
use php2rs_jackalope_jackalope::NotImplementedException;
use php2rs_jackalope_jackalope::node_type::NodeTypeManager;
use php2rs_jackalope_jackalope::query::qom::{PropertyValue, Selector};
use php2rs_phpcr_phpcr::node_type::NodeTypeManagerInterface;
use php2rs_phpcr_phpcr::query::InvalidQueryException;
use php2rs_phpcr_phpcr::query::qom::query_object_model_constants_interface::{
    JCR_JOIN_TYPE_INNER, JCR_JOIN_TYPE_LEFT_OUTER, JCR_JOIN_TYPE_RIGHT_OUTER,
    JCR_OPERATOR_EQUAL_TO, JCR_OPERATOR_GREATER_THAN, JCR_OPERATOR_GREATER_THAN_OR_EQUAL_TO,
    JCR_OPERATOR_LESS_THAN, JCR_OPERATOR_LESS_THAN_OR_EQUAL_TO, JCR_OPERATOR_LIKE,
    JCR_OPERATOR_NOT_EQUAL_TO, JCR_ORDER_ASCENDING, JCR_ORDER_DESCENDING,
};
use php2rs_phpcr_phpcr::query::qom::{
    AndInterface, ChildNodeInterface, ChildNodeJoinConditionInterface, ComparisonInterface,
    ConstraintInterface, ConstraintKind, DescendantNodeInterface,
    DescendantNodeJoinConditionInterface, EquiJoinConditionInterface, FullTextSearchInterface,
    JoinConditionInterface, JoinConditionKind, JoinInterface, LiteralInterface, NotInterface,
    OperandInterface, OperandKind, OrInterface, OrderingInterface, PropertyExistenceInterface,
    PropertyValueInterface, QueryObjectModelInterface, SameNodeInterface, SelectorInterface,
    SourceInterface, SourceKind,
};
use php2rs_phpcr_phpcr::{ExceptionClass, NamespaceException};

use crate::database::{Database, wait};
use crate::support::{Platform, from_dbal, text};
use crate::util::Xpath;

/// The namespaces for the function `xpath()` of PostgreSQL.
const POSTGRESQL_NAMESPACES: &str = "ARRAY[ARRAY['sv', 'http://www.jcp.org/jcr/sv/1.0']]";

/// What the walker asks the node type manager.
///
/// PHP needs the class [`NodeTypeManager`] of Jackalope, because the
/// interface of PHPCR has no method for the subtypes.
pub trait Subtypes: fmt::Debug {
    /// Whether the node type exists.
    ///
    /// # Errors
    ///
    /// The errors of the backend.
    fn has_node_type(&self, name: &str) -> Result<bool, Thrown>;

    /// The names of the direct and indirect subtypes.
    ///
    /// # Errors
    ///
    /// The errors of the backend.
    fn get_subtypes(&self, name: &str) -> Result<Vec<String>, Thrown>;
}

impl Subtypes for NodeTypeManager {
    fn has_node_type(&self, name: &str) -> Result<bool, Thrown> {
        NodeTypeManagerInterface::has_node_type(self, name)
    }

    fn get_subtypes(&self, name: &str) -> Result<Vec<String>, Thrown> {
        Ok(Self::get_subtypes(self, name)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }
}

/// What [`QomWalker::walk_qom_query`] gives.
#[derive(Debug, Clone)]
pub struct WalkedQuery {
    /// The selectors, with the primary one at the start.
    pub selectors: Vec<Selector>,
    /// The alias of the table for the name of each selector.
    pub aliases: IndexMap<String, String>,
    /// The query. Its only parameter is the name of the workspace.
    pub sql: String,
}

/// Makes a query in SQL from a query object model.
pub struct QomWalker<'a> {
    node_type_manager: &'a dyn Subtypes,
    /// The alias of the table for the name of each selector.
    alias: IndexMap<String, String>,
    /// The node type of the source, if the source is one selector.
    source_node_type: Option<String>,
    database: Database,
    platform: SharedPlatform,
    family: Platform,
    namespaces: Vec<(String, String)>,
}

impl fmt::Debug for QomWalker<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QomWalker")
            .field("alias", &self.alias)
            .field("platform", &self.platform.class())
            .finish_non_exhaustive()
    }
}

impl<'a> QomWalker<'a> {
    /// Makes a walker for the database of the connection.
    ///
    /// # Errors
    ///
    /// The error of a connection that cannot tell its platform.
    pub fn new(
        manager: &'a dyn Subtypes,
        connection: Arc<Connection>,
        namespaces: Vec<(String, String)>,
    ) -> Result<Self, Thrown> {
        let platform = wait(connection.get_shared_database_platform())?;
        Ok(Self {
            node_type_manager: manager,
            alias: IndexMap::new(),
            source_node_type: None,
            database: Database::new(connection),
            family: Platform::of(platform.class()),
            platform,
            namespaces,
        })
    }

    fn table_alias(&mut self, selector_name: &str) -> String {
        let selector_alias = self.selector_alias(selector_name);
        let next = self.alias.len();
        self.alias
            .entry(selector_alias)
            .or_insert_with(|| format!("n{next}"))
            .clone()
    }

    fn selector_alias(&self, selector_name: &str) -> String {
        // The name before the point.
        let alias = selector_name.split('.').next().unwrap_or_default();
        let alias = if alias.starts_with('[') {
            let end = alias.char_indices().next_back().map_or(0, |(end, _)| end);
            alias.get(1..end).unwrap_or_default()
        } else {
            alias
        };
        if self.source_node_type.as_deref() == Some(alias) {
            return String::new();
        }
        alias.to_owned()
    }

    /// Makes the query. PHP takes the limit and the offset from the class of
    /// Jackalope; the interface of PHPCR does not have them.
    ///
    /// # Errors
    ///
    /// The error for a query with an unknown node type or with a part that
    /// the walker or the database does not support.
    pub fn walk_qom_query(
        &mut self,
        qom: &dyn QueryObjectModelInterface,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> Result<WalkedQuery, Thrown> {
        let source = qom.get_source();
        let selectors = self.validate_source(&*source)?;
        let source_sql = self.walk_source(&*source)?;
        let constraint_sql = match qom.get_constraint() {
            Some(constraint) => format!(" AND {}", self.walk_constraint(&*constraint)?),
            None => String::new(),
        };
        let orderings = qom.get_orderings();
        let ordering_sql = if orderings.is_empty() {
            String::new()
        } else {
            format!(" {}", self.walk_orderings(&orderings)?)
        };
        let sql = format!(
            "SELECT {} {source_sql}{constraint_sql}{ordering_sql}",
            self.get_columns()
        );

        // These databases have no offset without a limit.
        let needs_limit = matches!(self.family, Platform::MySql | Platform::Sqlite);
        let limit = limit.or_else(|| (offset.is_some() && needs_limit).then_some(i64::MAX));
        let sql = self
            .platform
            .modify_limit_query(&sql, limit, offset.unwrap_or(0))
            .map_err(|error| from_dbal(&error.into()))?;
        Ok(WalkedQuery {
            selectors,
            aliases: self.alias.clone(),
            sql,
        })
    }

    /// The columns of the tables that the walker uses until now.
    #[must_use]
    pub fn get_columns(&self) -> String {
        if self.alias.is_empty() {
            return "*".to_owned();
        }
        let columns: Vec<_> = self
            .alias
            .values()
            .flat_map(|alias| {
                ["path", "identifier", "props"]
                    .map(|column| format!("{alias}.{column} AS {alias}_{column}"))
            })
            .collect();
        columns.join(", ")
    }

    fn validate_source(&self, source: &dyn SourceInterface) -> Result<Vec<Selector>, Thrown> {
        match source.kind() {
            SourceKind::Selector(selector) => {
                self.validate_selector_source(selector)?;
                Ok(vec![Selector::new(
                    selector.get_selector_name(),
                    selector.get_node_type_name(),
                )])
            }
            SourceKind::Join(join) => self.validate_join_source(join),
            SourceKind::Other => Ok(Vec::new()),
        }
    }

    fn validate_selector_source(&self, source: &dyn SelectorInterface) -> Result<(), Thrown> {
        let node_type = source.get_node_type_name();
        if self.node_type_manager.has_node_type(node_type)? {
            return Ok(());
        }
        let mut message = format!("Selected node type does not exist: {node_type}");
        let alias = source.get_selector_name();
        if !alias.is_empty() {
            message = format!("{message} AS {alias}");
        }
        Err(InvalidQueryException::thrown(message))
    }

    fn validate_join_source(&self, source: &dyn JoinInterface) -> Result<Vec<Selector>, Thrown> {
        let mut left = self.validate_source(&**source.get_left())?;
        let mut right = self.validate_source(&**source.get_right())?;
        // The primary selector is the first one.
        if source.get_join_type() == JCR_JOIN_TYPE_RIGHT_OUTER {
            right.append(&mut left);
            return Ok(right);
        }
        left.append(&mut right);
        Ok(left)
    }

    /// `FROM` and `WHERE` for a source.
    ///
    /// # Errors
    ///
    /// The error for a join that is not supported.
    pub fn walk_source(&mut self, source: &dyn SourceInterface) -> Result<String, Thrown> {
        match source.kind() {
            SourceKind::Selector(selector) => self.walk_selector_source(selector),
            SourceKind::Join(join) => self.walk_join_source(join, true),
            SourceKind::Other => Err(NotImplementedException::thrown(format!(
                "The source class '{source:?}' is not supported"
            ))),
        }
    }

    /// `FROM` and `WHERE` for one selector.
    ///
    /// # Errors
    ///
    /// The errors of the node type manager.
    pub fn walk_selector_source(
        &mut self,
        source: &dyn SelectorInterface,
    ) -> Result<String, Thrown> {
        self.source_node_type = Some(source.get_node_type_name().to_owned());
        let alias = self.table_alias(source.get_selector_name());
        let node_type_clause = self.sql_node_type_clause(&alias, source.get_node_type_name())?;
        Ok(format!(
            "FROM phpcr_nodes {alias} WHERE {alias}.workspace_name = ? AND {node_type_clause}"
        ))
    }

    /// The first selector of the condition of a join.
    fn left_join_selector(condition: &dyn JoinConditionInterface) -> Result<&str, Thrown> {
        Ok(match condition.kind() {
            JoinConditionKind::ChildNodeJoinCondition(left) => left.get_child_selector_name(),
            JoinConditionKind::DescendantNodeJoinCondition(left) => {
                left.get_ancestor_selector_name()
            }
            JoinConditionKind::SameNodeJoinCondition(left) => left.get_selector1_name(),
            JoinConditionKind::EquiJoinCondition(left) => left.get_selector1_name(),
            JoinConditionKind::Other => {
                return Err(Thrown::new(
                    "BadMethodCallException",
                    "Supplied join type should implement getSelector2Name() or be an instance of \
                     ChildNodeJoinConditionInterface or DescendantNodeJoinConditionInterface",
                    0,
                ));
            }
        })
    }

    fn left_most_join(source: &dyn JoinInterface) -> &dyn JoinInterface {
        match source.get_left().kind() {
            SourceKind::Join(left) => Self::left_most_join(left),
            SourceKind::Selector(_) | SourceKind::Other => source,
        }
    }

    /// `FROM`, `JOIN` and, for the outer join (`root`), `WHERE`.
    ///
    /// # Errors
    ///
    /// The error for a join that is not supported.
    pub fn walk_join_source(
        &mut self,
        source: &dyn JoinInterface,
        root: bool,
    ) -> Result<String, Thrown> {
        let left = source.get_left().kind();
        self.source_node_type = match left {
            SourceKind::Selector(selector) => Some(selector.get_node_type_name().to_owned()),
            SourceKind::Join(_) | SourceKind::Other => None,
        };
        let SourceKind::Selector(right) = source.get_right().kind() else {
            return Err(NotImplementedException::thrown(
                "The right side of the join should not consist of another join",
            ));
        };

        let (mut sql, left_alias, left) = match left {
            SourceKind::Selector(selector) => {
                let alias = self.table_alias(selector.get_selector_name());
                (format!("FROM phpcr_nodes {alias} "), alias, selector)
            }
            SourceKind::Join(join) => {
                // One step to the left, until there is a selector.
                let sql = format!("{} ", self.walk_join_source(join, false)?);
                let left_most = Self::left_most_join(source);
                let selector = Self::left_join_selector(&**left_most.get_join_condition())?;
                let alias = self.table_alias(selector);
                let SourceKind::Selector(left) = left_most.get_left().kind() else {
                    return Err(unknown_source());
                };
                (sql, alias, left)
            }
            SourceKind::Other => return Err(unknown_source()),
        };
        let right_alias = self.table_alias(right.get_selector_name());
        let node_type_clause =
            self.sql_node_type_clause(&right_alias, right.get_node_type_name())?;

        let join = match source.get_join_type() {
            JCR_JOIN_TYPE_INNER => Some("INNER"),
            JCR_JOIN_TYPE_LEFT_OUTER => Some("LEFT"),
            JCR_JOIN_TYPE_RIGHT_OUTER => Some("RIGHT"),
            _ => None,
        };
        if let Some(join) = join {
            let _ = write!(sql, "{join} JOIN phpcr_nodes {right_alias} ");
        }
        let condition = self.walk_join_condition(left, right, &**source.get_join_condition())?;
        let _ = write!(
            sql,
            "ON ( {left_alias}.workspace_name = {right_alias}.workspace_name AND {node_type_clause} AND {condition} ) "
        );
        if root {
            let node_type_clause =
                self.sql_node_type_clause(&left_alias, left.get_node_type_name())?;
            let _ = write!(
                sql,
                "WHERE {left_alias}.workspace_name = ? AND {node_type_clause}"
            );
        }
        Ok(sql)
    }

    /// The condition of a join.
    ///
    /// # Errors
    ///
    /// The error for the condition that two nodes are the same.
    pub fn walk_join_condition(
        &mut self,
        left: &dyn SelectorInterface,
        right: &dyn SelectorInterface,
        condition: &dyn JoinConditionInterface,
    ) -> Result<String, Thrown> {
        match condition.kind() {
            JoinConditionKind::ChildNodeJoinCondition(condition) => {
                Ok(self.walk_child_node_join_condition(condition))
            }
            JoinConditionKind::DescendantNodeJoinCondition(condition) => {
                Ok(self.walk_descendant_node_join_condition(condition))
            }
            JoinConditionKind::EquiJoinCondition(condition) => self.walk_equi_join_condition(
                left.get_selector_name(),
                right.get_selector_name(),
                condition,
            ),
            JoinConditionKind::SameNodeJoinCondition(_) => Err(NotImplementedException::thrown(
                "Jackalope\\Query\\QOM\\SameNodeJoinCondition",
            )),
            JoinConditionKind::Other => {
                Err(NotImplementedException::thrown(format!("{condition:?}")))
            }
        }
    }

    /// The condition that one node is a child of the other.
    pub fn walk_child_node_join_condition(
        &mut self,
        condition: &dyn ChildNodeJoinConditionInterface,
    ) -> String {
        let right = self.table_alias(condition.get_child_selector_name());
        let left = self.table_alias(condition.get_parent_selector_name());
        let path = self
            .platform
            .get_concat_expression(&[&format!("{left}.path"), "'/%'"]);
        format!("({right}.path LIKE {path} AND {right}.depth = {left}.depth + 1) ")
    }

    /// The condition that one node is below the other.
    pub fn walk_descendant_node_join_condition(
        &mut self,
        condition: &dyn DescendantNodeJoinConditionInterface,
    ) -> String {
        let right = self.table_alias(condition.get_descendant_selector_name());
        let left = self.table_alias(condition.get_ancestor_selector_name());
        let path = self
            .platform
            .get_concat_expression(&[&format!("{left}.path"), "'/%'"]);
        format!("{right}.path LIKE {path} ")
    }

    /// The condition that two properties have the same value.
    ///
    /// # Errors
    ///
    /// The error for a database without `XPath`.
    pub fn walk_equi_join_condition(
        &mut self,
        left_selector_name: &str,
        right_selector_name: &str,
        condition: &dyn EquiJoinConditionInterface,
    ) -> Result<String, Thrown> {
        let left = PropertyValue::new(left_selector_name, condition.get_property1_name());
        let right = PropertyValue::new(right_selector_name, condition.get_property2_name());
        Ok(format!(
            "{} {} {}",
            self.walk_operand(&left)?,
            Self::walk_operator(JCR_OPERATOR_EQUAL_TO),
            self.walk_operand(&right)?
        ))
    }

    /// The condition for a constraint.
    ///
    /// # Errors
    ///
    /// The error for a constraint that is not correct or not supported.
    pub fn walk_constraint(
        &mut self,
        constraint: &dyn ConstraintInterface,
    ) -> Result<String, Thrown> {
        match constraint.kind() {
            ConstraintKind::And(constraint) => self.walk_and_constraint(constraint),
            ConstraintKind::Or(constraint) => self.walk_or_constraint(constraint),
            ConstraintKind::Not(constraint) => self.walk_not_constraint(constraint),
            ConstraintKind::Comparison(constraint) => self.walk_comparison_constraint(constraint),
            ConstraintKind::DescendantNode(constraint) => {
                self.walk_descendant_node_constraint(constraint)
            }
            ConstraintKind::ChildNode(constraint) => {
                Ok(self.walk_child_node_constraint(constraint))
            }
            ConstraintKind::PropertyExistence(constraint) => {
                self.walk_property_existence_constraint(constraint)
            }
            ConstraintKind::SameNode(constraint) => Ok(self.walk_same_node_constraint(constraint)),
            ConstraintKind::FullTextSearch(constraint) => {
                self.walk_full_text_search_constraint(constraint)
            }
            ConstraintKind::Other => Err(InvalidQueryException::thrown(format!(
                "Constraint {constraint:?} not yet supported."
            ))),
        }
    }

    /// The condition that the node has this path.
    pub fn walk_same_node_constraint(&mut self, constraint: &dyn SameNodeInterface) -> String {
        format!(
            "{}.path = '{}'",
            self.table_alias(constraint.get_selector_name()),
            constraint.get_path()
        )
    }

    /// The condition that a property has this text.
    ///
    /// # Errors
    ///
    /// The error for an expression that is no literal.
    pub fn walk_full_text_search_constraint(
        &mut self,
        constraint: &dyn FullTextSearchInterface,
    ) -> Result<String, Thrown> {
        let expression = constraint.get_full_text_search_expression();
        let OperandKind::Literal(literal) = expression.kind() else {
            return Err(NotImplementedException::thrown(format!(
                "Expected full text search expression to be of type Literal, but got {}",
                operand_class(&**expression)
            )));
        };
        let alias = self.table_alias(constraint.get_selector_name());
        let Some(property) = constraint.get_property_name() else {
            // The argument of a private method in PHP.
            return Err(Thrown::new(
                "TypeError",
                "Jackalope\\Transport\\DoctrineDBAL\\Query\\QOMWalker::sqlXpathExtractValue(): \
                 Argument #2 ($property) must be of type string, null given",
                0,
            ));
        };
        let value = self.sql_xpath_extract_value(&alias, property, "props")?;
        let pattern = format!("%{}%", literal_text(literal.get_literal_value())?);
        Ok(format!("{value} LIKE {}", self.quote(&pattern)?))
    }

    /// The condition that the node has this property.
    ///
    /// # Errors
    ///
    /// The error for a database without `XPath`.
    pub fn walk_property_existence_constraint(
        &mut self,
        constraint: &dyn PropertyExistenceInterface,
    ) -> Result<String, Thrown> {
        let alias = self.table_alias(constraint.get_selector_name());
        self.sql_xpath_value_exists(&alias, constraint.get_property_name())
    }

    /// The condition that the node is below this path.
    ///
    /// # Errors
    ///
    /// The error for a path with `/` at its end.
    pub fn walk_descendant_node_constraint(
        &mut self,
        constraint: &dyn DescendantNodeInterface,
    ) -> Result<String, Thrown> {
        let path = match constraint.get_ancestor_path() {
            "/" => "",
            path if path.ends_with('/') => {
                return Err(InvalidQueryException::thrown(format!(
                    "Trailing slash in {path}"
                )));
            }
            path => path,
        };
        let alias = self.table_alias(constraint.get_selector_name());
        Ok(format!("{alias}.path LIKE '{path}/%'"))
    }

    /// The condition that the node has this parent.
    pub fn walk_child_node_constraint(&mut self, constraint: &dyn ChildNodeInterface) -> String {
        format!(
            "{}.parent = '{}'",
            self.table_alias(constraint.get_selector_name()),
            constraint.get_parent_path().replace('\'', "\\'")
        )
    }

    /// `AND`.
    ///
    /// # Errors
    ///
    /// The errors of the two constraints.
    pub fn walk_and_constraint(&mut self, constraint: &dyn AndInterface) -> Result<String, Thrown> {
        Ok(format!(
            "({} AND {})",
            self.walk_constraint(&**constraint.get_constraint1())?,
            self.walk_constraint(&**constraint.get_constraint2())?
        ))
    }

    /// `OR`.
    ///
    /// # Errors
    ///
    /// The errors of the two constraints.
    pub fn walk_or_constraint(&mut self, constraint: &dyn OrInterface) -> Result<String, Thrown> {
        Ok(format!(
            "({} OR {})",
            self.walk_constraint(&**constraint.get_constraint1())?,
            self.walk_constraint(&**constraint.get_constraint2())?
        ))
    }

    /// `NOT`.
    ///
    /// # Errors
    ///
    /// The errors of the constraint.
    pub fn walk_not_constraint(&mut self, constraint: &dyn NotInterface) -> Result<String, Thrown> {
        Ok(format!(
            "NOT ({})",
            self.walk_constraint(&**constraint.get_constraint())?
        ))
    }

    /// The condition for two operands with an operator.
    ///
    /// # Errors
    ///
    /// The error for an operand that is not supported, or for an unknown
    /// namespace.
    pub fn walk_comparison_constraint(
        &mut self,
        constraint: &dyn ComparisonInterface,
    ) -> Result<String, Thrown> {
        let operator = Self::walk_operator(constraint.get_operator());
        let operand1 = &**constraint.get_operand1();
        let operand2 = &**constraint.get_operand2();

        // PHP also permits the literal at the left. The types here do not:
        // a literal is no dynamic operand.
        if let OperandKind::Literal(literal) = operand2.kind() {
            let is_text = matches!(literal.get_literal_value(), Value::String(_));
            let is_equality = matches!(operator, "=" | "!=");
            match operand1.kind() {
                _ if is_text && !is_equality => {}
                OperandKind::NodeName(operand) => {
                    let alias = self.table_alias(operand.get_selector_name());
                    let name = self.node_name(literal)?;
                    return Ok(format!(
                        "{} {operator} {}",
                        self.sql_node_name(&alias),
                        self.quote(&name)?
                    ));
                }
                OperandKind::PropertyValue(operand)
                    if !matches!(operand.get_property_name(), "jcr:path" | "jcr:uuid") =>
                {
                    return match literal.get_literal_value() {
                        Value::Int(_) | Value::Float(_) => {
                            self.walk_num_comparison_constraint(operand, literal, operator)
                        }
                        Value::Bool(_) => {
                            self.walk_bool_comparison_constraint(operand, literal, operator)
                        }
                        _ => self.walk_text_comparison_constraint(operand, literal, operator),
                    };
                }
                _ => {}
            }
        }
        Ok(format!(
            "{} {operator} {}",
            self.walk_operand(operand1)?,
            self.walk_operand(operand2)?
        ))
    }

    /// The literal with the URI of its namespace in place of the prefix.
    fn node_name(&self, literal: &dyn LiteralInterface) -> Result<String, Thrown> {
        let name = literal_text(literal.get_literal_value())?;
        let Some((prefix, local_name)) = name.split_once(':') else {
            return Ok(name);
        };
        let Some((_, uri)) = self.namespaces.iter().find(|(known, _)| known == prefix) else {
            return Err(NamespaceException::thrown(format!(
                "The namespace {prefix} was not registered."
            )));
        };
        Ok(format!("{uri}:{local_name}"))
    }

    /// The condition for a property and a text.
    ///
    /// # Errors
    ///
    /// The error for a database without `XPath`.
    pub fn walk_text_comparison_constraint(
        &mut self,
        property_operand: &dyn PropertyValueInterface,
        literal_operand: &dyn LiteralInterface,
        operator: &str,
    ) -> Result<String, Thrown> {
        let alias = self.table_alias(property_operand.get_selector_name());
        let value = literal_value(literal_operand)?;
        self.sql_xpath_compare_property_value(
            &alias,
            property_operand.get_property_name(),
            &value,
            operator,
        )
    }

    /// The condition for a property and `true` or `false`.
    ///
    /// # Errors
    ///
    /// The error for a database without `XPath`.
    pub fn walk_bool_comparison_constraint(
        &mut self,
        property_operand: &dyn PropertyValueInterface,
        literal_operand: &dyn LiteralInterface,
        operator: &str,
    ) -> Result<String, Thrown> {
        let is_true = matches!(literal_operand.get_literal_value(), Value::Bool(true));
        let value = if is_true { "1" } else { "0" };
        let operand = self.walk_operand(property_operand)?;
        Ok(format!("{operand} {operator} {}", self.quote(value)?))
    }

    /// The condition for a property and a number.
    ///
    /// # Errors
    ///
    /// The error for a database without `XPath`.
    pub fn walk_num_comparison_constraint(
        &mut self,
        property_operand: &dyn PropertyValueInterface,
        literal_operand: &dyn LiteralInterface,
        operator: &str,
    ) -> Result<String, Thrown> {
        let alias = self.table_alias(property_operand.get_selector_name());
        let property = property_operand.get_property_name();
        let number = literal_text(literal_operand.get_literal_value())?;
        if operator != "=" {
            let value = self.sql_xpath_extract_num_value(&alias, property)?;
            return Ok(format!("{value} {operator} {number}"));
        }
        if self.family == Platform::MySql {
            return Ok(format!(
                "0 != FIND_IN_SET('{number}', REPLACE(EXTRACTVALUE({alias}.props, '//sv:property[@sv:name={}]/sv:value'), ' ', ','))",
                Xpath::escape(property)
            ));
        }
        self.sql_xpath_compare_property_value(&alias, property, &number, operator)
    }

    /// The operator in SQL. An unknown operator does not change.
    #[must_use]
    pub fn walk_operator(operator: &str) -> &str {
        match operator {
            JCR_OPERATOR_EQUAL_TO => "=",
            JCR_OPERATOR_GREATER_THAN => ">",
            JCR_OPERATOR_GREATER_THAN_OR_EQUAL_TO => ">=",
            JCR_OPERATOR_LESS_THAN => "<",
            JCR_OPERATOR_LESS_THAN_OR_EQUAL_TO => "<=",
            JCR_OPERATOR_NOT_EQUAL_TO => "!=",
            JCR_OPERATOR_LIKE => "LIKE",
            other => other,
        }
    }

    /// The expression for an operand.
    ///
    /// # Errors
    ///
    /// The error for an operand that is not supported.
    pub fn walk_operand(&mut self, operand: &dyn OperandInterface) -> Result<String, Thrown> {
        match operand.kind() {
            OperandKind::NodeName(operand) => {
                let alias = self.table_alias(operand.get_selector_name());
                Ok(self.sql_node_name(&alias))
            }
            OperandKind::NodeLocalName(operand) => {
                let alias = self.table_alias(operand.get_selector_name());
                Ok(format!("{alias}.local_name"))
            }
            OperandKind::LowerCase(operand) => {
                self.walk_operand(&**operand.get_operand())?;
                Err(self.undefined_method("getLowerExpression"))
            }
            OperandKind::UpperCase(operand) => {
                self.walk_operand(&**operand.get_operand())?;
                Err(self.undefined_method("getUpperExpression"))
            }
            OperandKind::Literal(operand) => self.quote(&literal_value(operand)?),
            OperandKind::PropertyValue(operand) => {
                let alias = self.table_alias(operand.get_selector_name());
                match operand.get_property_name() {
                    "jcr:path" => Ok(format!("{alias}.path")),
                    "jcr:uuid" => Ok(format!("{alias}.identifier")),
                    property => self.sql_xpath_extract_value(&alias, property, "props"),
                }
            }
            OperandKind::Length(operand) => {
                let operand = operand.get_property_value();
                let alias = self.table_alias(operand.get_selector_name());
                self.sql_xpath_extract_length(&alias, operand.get_property_name())
            }
            _ => Err(InvalidQueryException::thrown(format!(
                "Dynamic operand {} not yet supported.",
                operand_class(operand)
            ))),
        }
    }

    /// `ORDER BY`.
    ///
    /// # Errors
    ///
    /// The error for an operand that is not supported.
    pub fn walk_orderings(
        &mut self,
        orderings: &[Arc<dyn OrderingInterface>],
    ) -> Result<String, Thrown> {
        if orderings.is_empty() {
            return Ok(String::new());
        }
        let orderings: Result<Vec<_>, _> = orderings
            .iter()
            .map(|ordering| self.walk_ordering(&**ordering))
            .collect();
        Ok(format!("ORDER BY {}", orderings?.join(", ")))
    }

    /// One part of `ORDER BY`. A property is first in the order of its
    /// number.
    ///
    /// # Errors
    ///
    /// The error for an operand that is not supported.
    pub fn walk_ordering(&mut self, ordering: &dyn OrderingInterface) -> Result<String, Thrown> {
        let direction = match ordering.get_order() {
            JCR_ORDER_ASCENDING => "ASC",
            JCR_ORDER_DESCENDING => "DESC",
            other => other,
        };
        let operand = &**ordering.get_operand();
        let sql = self.walk_operand(operand)?;
        if let OperandKind::PropertyValue(operand) = operand.kind()
            && !matches!(operand.get_property_name(), "jcr:path" | "jcr:uuid")
        {
            let alias = self.table_alias(operand.get_selector_name());
            let number = self.sql_xpath_extract_value(
                &alias,
                operand.get_property_name(),
                "numerical_props",
            )?;
            return Ok(format!(
                "CAST({number} AS DECIMAL) {direction}, {sql} {direction}"
            ));
        }
        Ok(format!("{sql} {direction}"))
    }

    fn quote(&self, value: &str) -> Result<String, Thrown> {
        let quoted = self.database.quote(value)?;
        Ok(quoted.to_string_lossy().into_owned())
    }

    /// The name of the node, with the URI of its namespace.
    fn sql_node_name(&self, alias: &str) -> String {
        self.platform.get_concat_expression(&[
            &format!("{alias}.namespace"),
            &format!("(CASE {alias}.namespace WHEN '' THEN '' ELSE ':' END)"),
            &format!("{alias}.local_name"),
        ])
    }

    /// The error of PHP for a method that the platform does not have.
    fn undefined_method(&self, method: &str) -> Thrown {
        Thrown::new(
            "Error",
            format!(
                "Call to undefined method {}::{method}()",
                self.platform.class()
            ),
            0,
        )
    }

    /// The error for a database without `XPath`.
    ///
    /// Upstream wants to tell the name of the platform, but Doctrine DBAL 4
    /// does not have `getName()`.
    fn no_xpath(&self) -> Thrown {
        self.undefined_method("getName")
    }

    fn sql_xpath_value_exists(&self, alias: &str, property: &str) -> Result<String, Thrown> {
        let property = Xpath::escape(property);
        match self.family {
            Platform::MySql | Platform::Sqlite => Ok(format!(
                "EXTRACTVALUE({alias}.props, 'count(//sv:property[@sv:name={property}]/sv:value[1])') = 1"
            )),
            Platform::PostgreSql => Ok(format!(
                "xpath_exists('//sv:property[@sv:name={property}]/sv:value[1]', CAST({alias}.props AS xml), {POSTGRESQL_NAMESPACES}) = 't'"
            )),
            Platform::Oracle | Platform::Other => Err(self.no_xpath()),
        }
    }

    fn sql_xpath_extract_value(
        &self,
        alias: &str,
        property: &str,
        column: &str,
    ) -> Result<String, Thrown> {
        let property = Xpath::escape(property);
        match self.family {
            Platform::MySql | Platform::Sqlite => Ok(format!(
                "EXTRACTVALUE({alias}.{column}, '//sv:property[@sv:name={property}]/sv:value[1]')"
            )),
            Platform::PostgreSql => Ok(format!(
                "(xpath('//sv:property[@sv:name={property}]/sv:value[1]/text()', CAST({alias}.{column} AS xml), {POSTGRESQL_NAMESPACES}))[1]::text"
            )),
            Platform::Oracle | Platform::Other => Err(self.no_xpath()),
        }
    }

    fn sql_xpath_extract_num_value(&self, alias: &str, property: &str) -> Result<String, Thrown> {
        let value = self.sql_xpath_extract_value(alias, property, "props")?;
        Ok(if self.family == Platform::PostgreSql {
            format!("{value}::int")
        } else {
            format!("CAST({value} AS DECIMAL)")
        })
    }

    /// The attribute `length` of the first value.
    fn sql_xpath_extract_length(&self, alias: &str, property: &str) -> Result<String, Thrown> {
        let property = Xpath::escape(property);
        match self.family {
            Platform::MySql | Platform::Sqlite => Ok(format!(
                "EXTRACTVALUE({alias}.props, '//sv:property[@sv:name={property}]/sv:value[1]/@length')"
            )),
            Platform::PostgreSql => Ok(format!(
                "CAST((xpath('//sv:property[@sv:name={property}]/sv:value[1]/@length', CAST({alias}.props AS xml), {POSTGRESQL_NAMESPACES}))[1]::text AS bigint)"
            )),
            Platform::Oracle | Platform::Other => Err(self.no_xpath()),
        }
    }

    fn sql_xpath_compare_property_value(
        &self,
        alias: &str,
        property: &str,
        value: &str,
        operator: &str,
    ) -> Result<String, Thrown> {
        let property = Xpath::escape(property);
        let operator = Self::walk_operator(operator);
        match self.family {
            Platform::MySql | Platform::Sqlite => {
                // MySQL reads backslashes in a string as escape characters.
                let value = if self.family == Platform::MySql {
                    Xpath::escape(&Xpath::escape_backslashes(value))
                } else {
                    Xpath::escape(value)
                };
                Ok(format!(
                    "EXTRACTVALUE({alias}.props, 'count(//sv:property[@sv:name={property}]/sv:value[text(){operator}{value}]) > 0')"
                ))
            }
            Platform::PostgreSql => Ok(format!(
                "xpath_exists('//sv:property[@sv:name={property}]/sv:value[text(){operator}{}]', CAST({alias}.props AS xml), {POSTGRESQL_NAMESPACES}) = 't'",
                Xpath::escape(value)
            )),
            Platform::Oracle | Platform::Other => Err(self.no_xpath()),
        }
    }

    /// The condition that the node has the type or one of its subtypes.
    fn sql_node_type_clause(&self, alias: &str, node_type: &str) -> Result<String, Thrown> {
        let subtypes = self.node_type_manager.get_subtypes(node_type)?;
        let names: Vec<_> = iter::once(node_type)
            .chain(subtypes.iter().map(String::as_str))
            .map(|name| format!("'{name}'"))
            .collect();
        Ok(format!("{alias}.type IN ({})", names.join(", ")))
    }
}

/// The error for a source that is no selector and no join.
fn unknown_source() -> Thrown {
    Thrown::new(
        "AssertionError",
        "assert($left instanceof QOM\\JoinInterface)",
        1,
    )
}

/// `get_class($operand)`.
fn operand_class(operand: &dyn OperandInterface) -> String {
    let name = match operand.kind() {
        OperandKind::FullTextSearchScore(_) => "FullTextSearchScore",
        OperandKind::Length(_) => "Length",
        OperandKind::LowerCase(_) => "LowerCase",
        OperandKind::NodeLocalName(_) => "NodeLocalName",
        OperandKind::NodeName(_) => "NodeName",
        OperandKind::PropertyValue(_) => "PropertyValue",
        OperandKind::UpperCase(_) => "UpperCase",
        OperandKind::BindVariableValue(_) => "BindVariableValue",
        OperandKind::Literal(_) => "Literal",
        OperandKind::Other => return format!("{operand:?}"),
    };
    format!("Jackalope\\Query\\QOM\\{name}")
}

/// The literal as text, with a date in UTC.
fn literal_value(operand: &dyn LiteralInterface) -> Result<String, Thrown> {
    let value = operand.get_literal_value();
    if let Some(date) = value
        .as_object()
        .and_then(|object| object.downcast_ref::<DateTime>())
    {
        let date = date.get().set_timezone(utc());
        return Ok(date.format("c"));
    }
    literal_text(value)
}

fn utc() -> TimeZone {
    TimeZone::identifier("UTC").unwrap_or(TimeZone::Offset(0))
}

/// The literal as text; an error for a value that has no text.
fn literal_text(value: &Value) -> Result<String, Thrown> {
    if matches!(value, Value::Null | Value::Array(_) | Value::Resource(_))
        || (value.as_object().is_some() && value.to_php_string_or_stringable().is_none())
    {
        return Err(Thrown::new(
            "TypeError",
            format!(
                "Jackalope\\Transport\\DoctrineDBAL\\Query\\QOMWalker::getLiteralValue(): \
                 Return value must be of type string, {} returned",
                value.debug_type()
            ),
            0,
        ));
    }
    Ok(text(value))
}
