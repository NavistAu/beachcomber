//! Versioned (`version = 1`) `:acl` policy engine.
//!
//! - Explicit `deny` always beats `allow` across all rules.
//! - Any parse, version, render, undefined-variable, non-boolean, or cycle error
//!   on any rule fails closed (`Decision::Deny`).
//! - Rules attach to `(provider, field)` nodes and cascade down from `*:acl` ->
//!   `<provider>:acl` -> `<provider>:acl.<ancestors...>` -> `<provider>:acl.<field>`.
//! - Inspection returns `{ "_": { "rules": { "<group>": { "<rule>": ... } } } }`
//!   so attached policy metadata never collides with child field names.

pub mod eval;
pub mod matcher;

use crate::key::{format_address, join, segments};
use eval::{evaluate_rule, is_template};
use matcher::{CompiledResourcePattern, normalize_facet};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Currently supported `:acl` policy schema version.
pub const SUPPORTED_VERSION: u32 = 1;

/// Rule outcome when a policy rule matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Allow,
    Deny,
}

impl Effect {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "allow" => Some(Self::Allow),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

/// Operation verb being authorized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Read,
    Write,
    Delete,
    Exec,
    #[serde(rename = "*")]
    Any,
}

impl Action {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "delete" => Some(Self::Delete),
            "exec" => Some(Self::Exec),
            "*" => Some(Self::Any),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Delete => "delete",
            Self::Exec => "exec",
            Self::Any => "*",
        }
    }

    pub fn matches(self, target: Action) -> bool {
        self == Action::Any || target == Action::Any || self == target
    }
}

/// Unix socket peer credentials attached to a client request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub uid: u32,
    pub gid: u32,
    pub groups: Vec<u32>,
    pub pid: u32,
    pub process: Option<String>,
}

/// Daemon process user information.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInfo {
    pub uid: u32,
    pub name: Option<String>,
    pub groups: Vec<u32>,
}

/// Authorization request evaluated against an [`AclStore`].
#[derive(Debug, Clone)]
pub struct AclRequest<'a> {
    pub principal: &'a str,
    pub action: Action,
    pub provider: &'a str,
    pub facet: Option<&'a str>,
    pub field: &'a str,
    pub path: Option<&'a str>,
    pub peer: Option<PeerInfo>,
    pub user: Option<UserInfo>,
}

impl AclRequest<'_> {
    /// Canonical key string for this request (e.g. `_:comb:put.version`, `*:acl`).
    pub fn canonical_key(&self) -> String {
        let head = match self.facet {
            Some(f) => format!("{}:{}", self.provider, normalize_facet(f)),
            None => self.provider.to_string(),
        };
        join(&head, self.field)
    }
}

/// Final authorization decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny { rule_id: String, reason: String },
}

impl Decision {
    pub fn is_allow(&self) -> bool {
        matches!(self, Self::Allow)
    }

    pub fn is_deny(&self) -> bool {
        matches!(self, Self::Deny { .. })
    }
}

/// Default decision when no rule matches and no rule errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DefaultPolicy {
    /// Local desktop default (v1).
    #[default]
    Allow,
    /// Strict default-deny hook for future external principals (e.g. `agent:cayce/*`).
    Deny,
}

/// A single `:acl` policy rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRule {
    pub version: u32,
    pub group: String,
    pub name: String,
    pub effect: String,
    pub principal: Vec<String>,
    pub action: Vec<String>,
    pub resource: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<String>,
}

impl PolicyRule {
    /// Canonical identifier `acl.<group>.<name>`.
    pub fn id(&self) -> String {
        format!("acl.{}.{}", self.group, self.name)
    }
}

/// Pre-compiled representation of a [`PolicyRule`] stored inside [`AclStore`].
#[derive(Debug, Clone)]
pub(crate) struct StoredRule {
    pub rule: PolicyRule,
    pub static_effect: Option<Effect>,
    pub static_principals: Option<Vec<String>>,
    pub static_actions: Option<Vec<Action>>,
    pub static_resources: Option<Vec<CompiledResourcePattern>>,
    pub compile_error: Option<String>,
}

impl StoredRule {
    fn compile(rule: PolicyRule) -> Self {
        let mut compile_error: Option<String> = None;

        let static_effect = if is_template(&rule.effect) {
            None
        } else {
            match Effect::parse(rule.effect.trim()) {
                Some(e) => Some(e),
                None => {
                    compile_error
                        .get_or_insert_with(|| format!("invalid effect '{}'", rule.effect));
                    None
                }
            }
        };

        let static_principals = if rule.principal.iter().any(|p| is_template(p)) {
            None
        } else {
            Some(rule.principal.clone())
        };

        let static_actions = if rule.action.iter().any(|a| is_template(a)) {
            None
        } else {
            let mut out = Vec::with_capacity(rule.action.len());
            for a in &rule.action {
                match Action::parse(a.trim()) {
                    Some(parsed) => out.push(parsed),
                    None => {
                        compile_error.get_or_insert_with(|| format!("invalid action '{a}'"));
                    }
                }
            }
            Some(out)
        };

        let static_resources = if rule.resource.iter().any(|r| is_template(r)) {
            None
        } else {
            let mut out = Vec::with_capacity(rule.resource.len());
            for r in &rule.resource {
                match CompiledResourcePattern::compile(r) {
                    Ok(pat) => out.push(pat),
                    Err(e) => {
                        compile_error.get_or_insert(e);
                    }
                }
            }
            Some(out)
        };

        Self {
            rule,
            static_effect,
            static_principals,
            static_actions,
            static_resources,
            compile_error,
        }
    }
}

/// Parse a grouped `:acl` TOML table with `[<group>._]` prototype inheritance into [`PolicyRule`]s.
///
/// Fails closed if:
/// - `version` is missing, non-integer, `0`, or `> SUPPORTED_VERSION`
/// - any required field (`effect`, `principal`, `action`, `resource`) is missing or empty
/// - any unknown field is present
/// - any static `effect`, `action`, or `resource` pattern is invalid (including brace cap)
pub fn parse_acl_table(value: &toml::Value) -> Result<Vec<PolicyRule>, String> {
    let root = value
        .as_table()
        .ok_or_else(|| "acl policy root must be a TOML table".to_string())?;

    let mut rules = Vec::new();

    for (group_name, group_val) in root {
        let group_tbl = group_val
            .as_table()
            .ok_or_else(|| format!("acl.{group_name}: group must be a TOML table"))?;

        let proto = match group_tbl.get("_") {
            Some(v) => {
                let t = v
                    .as_table()
                    .ok_or_else(|| format!("acl.{group_name}._: prototype must be a TOML table"))?;
                validate_rule_keys(t, &format!("acl.{group_name}._"))?;
                Some(t)
            }
            None => None,
        };

        for (rule_name, rule_val) in group_tbl {
            if rule_name == "_" {
                continue;
            }
            let rule_tbl = rule_val.as_table().ok_or_else(|| {
                format!("acl.{group_name}.{rule_name}: rule must be a TOML table")
            })?;
            let ctx = format!("acl.{group_name}.{rule_name}");
            validate_rule_keys(rule_tbl, &ctx)?;

            let get = |key: &str| -> Option<&toml::Value> {
                rule_tbl.get(key).or_else(|| proto.and_then(|p| p.get(key)))
            };

            // Mandatory static version check.
            let version_val =
                get("version").ok_or_else(|| format!("{ctx}: missing required 'version' field"))?;
            let version_i64 = version_val
                .as_integer()
                .ok_or_else(|| format!("{ctx}: 'version' must be a static integer"))?;
            let version = u32::try_from(version_i64).map_err(|_| {
                format!("{ctx}: unsupported policy version {version_i64} (supported: {SUPPORTED_VERSION})")
            })?;
            if version != SUPPORTED_VERSION {
                return Err(format!(
                    "{ctx}: unsupported policy version {version} (supported: {SUPPORTED_VERSION})"
                ));
            }

            let effect = get("effect")
                .and_then(toml::Value::as_str)
                .ok_or_else(|| format!("{ctx}: missing or non-string 'effect' field"))?
                .to_string();
            if !is_template(&effect) && Effect::parse(effect.trim()).is_none() {
                return Err(format!(
                    "{ctx}: invalid effect '{effect}' (expected 'allow' or 'deny')"
                ));
            }

            let principal = parse_string_or_list(get("principal"), &ctx, "principal", true)?;
            let action = parse_string_or_list(get("action"), &ctx, "action", true)?;
            for a in &action {
                if !is_template(a) && Action::parse(a.trim()).is_none() {
                    return Err(format!(
                        "{ctx}: invalid action '{a}' (expected read, write, delete, exec, or *)"
                    ));
                }
            }

            let resource = parse_string_or_list(get("resource"), &ctx, "resource", true)?;
            for r in &resource {
                if !is_template(r) {
                    CompiledResourcePattern::compile(r).map_err(|e| format!("{ctx}: {e}"))?;
                }
            }

            let conditions = parse_string_or_list(get("conditions"), &ctx, "conditions", false)?;

            rules.push(PolicyRule {
                version,
                group: group_name.clone(),
                name: rule_name.clone(),
                effect,
                principal,
                action,
                resource,
                conditions,
            });
        }
    }

    Ok(rules)
}

fn validate_rule_keys(tbl: &toml::map::Map<String, toml::Value>, ctx: &str) -> Result<(), String> {
    for key in tbl.keys() {
        if !matches!(
            key.as_str(),
            "version" | "effect" | "principal" | "action" | "resource" | "conditions"
        ) {
            return Err(format!("{ctx}: unknown field '{key}'"));
        }
    }
    Ok(())
}

fn parse_string_or_list(
    val: Option<&toml::Value>,
    ctx: &str,
    field: &str,
    required: bool,
) -> Result<Vec<String>, String> {
    let Some(v) = val else {
        return if required {
            Err(format!("{ctx}: missing required '{field}' field"))
        } else {
            Ok(Vec::new())
        };
    };
    match v {
        toml::Value::String(s) => Ok(vec![s.clone()]),
        toml::Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| format!("{ctx}: '{field}' entries must be strings"))?;
                out.push(s.to_string());
            }
            if required && out.is_empty() {
                return Err(format!("{ctx}: '{field}' must not be empty"));
            }
            Ok(out)
        }
        _ => Err(format!(
            "{ctx}: '{field}' must be a string or list of strings"
        )),
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct AclStoreInner {
    /// Rules attached to `(provider, canonical_field)` nodes.
    nodes: BTreeMap<(String, String), Vec<StoredRule>>,
}

impl AclStoreInner {
    pub fn find_rule(&self, short_id: &str) -> Option<&StoredRule> {
        let (group, name) = short_id.split_once('.')?;
        for rules in self.nodes.values() {
            if let Some(found) = rules
                .iter()
                .find(|r| r.rule.group == group && r.rule.name == name)
            {
                return Some(found);
            }
        }
        None
    }
}

/// Tree-attached `:acl` policy store.
#[derive(Debug, Clone, Default)]
pub struct AclStore {
    inner: Arc<AclStoreInner>,
}

impl AclStore {
    /// Empty policy store with no attached rules.
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach `rules` to the `(provider, field)` node.
    ///
    /// Examples:
    /// - `("*", "")` for `*:acl`
    /// - `("_", "")` for `_:acl`
    /// - `("git", "branch")` for `git:acl.branch`
    pub fn attach(&mut self, provider: &str, field: &str, rules: Vec<PolicyRule>) {
        let inner = Arc::make_mut(&mut self.inner);
        let entry = inner
            .nodes
            .entry((provider.to_string(), field.to_string()))
            .or_default();
        entry.extend(rules.into_iter().map(StoredRule::compile));
    }

    /// Built-in v1 system policy store (`acl.self.readonly` at `_:acl`,
    /// `acl.self.protect_acl` at `*:acl`).
    pub fn system() -> Self {
        let mut store = Self::new();

        store.attach(
            "_",
            "",
            vec![PolicyRule {
                version: SUPPORTED_VERSION,
                group: "self".to_string(),
                name: "readonly".to_string(),
                effect: "deny".to_string(),
                principal: vec!["*".to_string()],
                action: vec!["write".to_string(), "delete".to_string()],
                resource: vec![
                    "_:{put,persist,final:put,final:persist,template:put,template:persist,macro,cache,eval:memo}"
                        .to_string(),
                    "_:{put,persist,final:put,final:persist,template:put,template:persist,macro,cache,eval:memo}.**"
                        .to_string(),
                    "!_:{put,persist,template:put,template:persist,eval:memo}.theme".to_string(),
                    "!_:{put,persist}.theme_overrides".to_string(),
                    "!_:{put,persist}.theme_overrides.**".to_string(),
                    "!_:{put,persist}.ditty".to_string(),
                    "!_:{put,persist}.ditty.**".to_string(),
                ],
                conditions: Vec::new(),
            }],
        );

        store.attach(
            "*",
            "",
            vec![PolicyRule {
                version: SUPPORTED_VERSION,
                group: "self".to_string(),
                name: "protect_acl".to_string(),
                effect: "deny".to_string(),
                principal: vec!["*".to_string()],
                action: vec!["write".to_string(), "delete".to_string()],
                resource: vec!["*:acl".to_string(), "*:acl.**".to_string()],
                conditions: Vec::new(),
            }],
        );

        store
    }

    /// Inspect rules attached directly to `(provider, field)` in unambiguous attachment layout:
    /// `{ "_": { "rules": { "<group>": { "<rule>": ... } } } }`, or `{}` when none are attached.
    pub fn inspect_node(&self, provider: &str, field: &str) -> serde_json::Value {
        let Some(rules) = self
            .inner
            .nodes
            .get(&(provider.to_string(), field.to_string()))
        else {
            return serde_json::json!({});
        };
        if rules.is_empty() {
            return serde_json::json!({});
        }

        let mut groups = serde_json::Map::new();
        for stored in rules {
            let r = &stored.rule;
            let group_obj = groups
                .entry(r.group.clone())
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if let serde_json::Value::Object(map) = group_obj {
                let mut rule_obj = serde_json::Map::new();
                rule_obj.insert("version".into(), serde_json::json!(r.version));
                rule_obj.insert("effect".into(), serde_json::json!(r.effect));
                rule_obj.insert("principal".into(), serde_json::json!(r.principal));
                rule_obj.insert("action".into(), serde_json::json!(r.action));
                rule_obj.insert("resource".into(), serde_json::json!(r.resource));
                if !r.conditions.is_empty() {
                    rule_obj.insert("conditions".into(), serde_json::json!(r.conditions));
                }
                map.insert(r.name.clone(), serde_json::Value::Object(rule_obj));
            }
        }

        serde_json::json!({
            "_": {
                "rules": serde_json::Value::Object(groups),
            }
        })
    }

    /// Evaluate `req` using the desktop default (`DefaultPolicy::Allow`).
    pub fn evaluate(&self, req: &AclRequest<'_>) -> Decision {
        self.evaluate_with_default(req, DefaultPolicy::Allow)
    }

    /// Evaluate `req` with an explicit fallback [`DefaultPolicy`] when no rule matches.
    pub fn evaluate_with_default(
        &self,
        req: &AclRequest<'_>,
        default_policy: DefaultPolicy,
    ) -> Decision {
        let mut chain: Vec<(String, String)> = Vec::new();
        // 1. Global root `*:acl`
        chain.push(("*".to_string(), String::new()));
        // 2. Provider root `<provider>:acl`
        if req.provider != "*" {
            chain.push((req.provider.to_string(), String::new()));
        }
        // 3. Field ancestors `<provider>:acl.<ancestor>` ... `<provider>:acl.<field>`
        if !req.field.is_empty() {
            let segs = segments(req.field);
            for len in 1..=segs.len() {
                let addr = format_address(&segs[..len]);
                chain.push((req.provider.to_string(), addr));
            }
        }

        let mut any_allow = false;

        for node_key in &chain {
            let Some(rules) = self.inner.nodes.get(node_key) else {
                continue;
            };
            for stored in rules {
                match evaluate_rule(stored, req, &self.inner, None) {
                    Err(reason) => {
                        return Decision::Deny {
                            rule_id: stored.rule.id(),
                            reason,
                        };
                    }
                    Ok(Some(Effect::Deny)) => {
                        let rule_id = stored.rule.id();
                        return Decision::Deny {
                            reason: format!("denied by {rule_id}"),
                            rule_id,
                        };
                    }
                    Ok(Some(Effect::Allow)) => {
                        any_allow = true;
                    }
                    Ok(None) => {}
                }
            }
        }

        if any_allow {
            return Decision::Allow;
        }

        match default_policy {
            DefaultPolicy::Allow => Decision::Allow,
            DefaultPolicy::Deny => Decision::Deny {
                rule_id: "acl.default".to_string(),
                reason: "denied by default policy".to_string(),
            },
        }
    }
}

/// Convenience alias for [`AclStore::system`].
pub fn system_acl_store() -> AclStore {
    AclStore::system()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req<'a>(
        action: Action,
        provider: &'a str,
        facet: Option<&'a str>,
        field: &'a str,
    ) -> AclRequest<'a> {
        AclRequest {
            principal: "cli",
            action,
            provider,
            facet,
            field,
            path: None,
            peer: None,
            user: None,
        }
    }

    #[test]
    fn system_rules_protect_self_root_and_telemetry_while_allowing_theme() {
        let store = system_acl_store();

        // Root `put _` denied
        let d = store.evaluate(&req(Action::Write, "_", Some("comb:put"), ""));
        assert!(matches!(d, Decision::Deny { ref rule_id, .. } if rule_id == "acl.self.readonly"));

        // `_.version` denied on put, persist, final:put, final:persist, template:put, template:persist
        for facet in [
            "put",
            "comb:put",
            "persist",
            "comb:put:persist",
            "final:put",
            "final:persist",
            "final:put:persist",
            "template:put",
            "template:persist",
            "template:put:persist",
        ] {
            let d = store.evaluate(&req(Action::Write, "_", Some(facet), "version"));
            assert!(
                matches!(d, Decision::Deny { ref rule_id, .. } if rule_id == "acl.self.readonly"),
                "expected deny for _:{facet}.version, got {d:?}"
            );
            let d_del = store.evaluate(&req(Action::Delete, "_", Some(facet), "pid"));
            assert!(
                matches!(d_del, Decision::Deny { ref rule_id, .. } if rule_id == "acl.self.readonly"),
                "expected delete deny for _:{facet}.pid, got {d_del:?}"
            );
        }

        // Nested telemetry like `_.themes.dark.bg` denied
        assert!(
            store
                .evaluate(&req(Action::Write, "_", Some("comb:put"), "themes.dark.bg"))
                .is_deny()
        );

        // `_.theme` allowed on put, persist, template:put, template:persist — still denied on final:put
        for facet in [
            "comb:put",
            "comb:put:persist",
            "template:put",
            "template:put:persist",
        ] {
            assert_eq!(
                store.evaluate(&req(Action::Write, "_", Some(facet), "theme")),
                Decision::Allow,
                "expected allow for _:{facet}.theme"
            );
        }
        assert!(
            store
                .evaluate(&req(Action::Write, "_", Some("final:put"), "theme"))
                .is_deny()
        );

        // `_.theme_overrides` and nested `_.theme_overrides.fg.accent` allowed on put/persist
        for field in ["theme_overrides", "theme_overrides.fg.accent"] {
            for facet in ["comb:put", "comb:put:persist"] {
                assert_eq!(
                    store.evaluate(&req(Action::Write, "_", Some(facet), field)),
                    Decision::Allow,
                    "expected allow for _:{facet}.{field}"
                );
            }
        }

        // Reads on `_` are allowed
        assert_eq!(
            store.evaluate(&req(Action::Read, "_", Some("comb:put"), "version")),
            Decision::Allow
        );
    }

    #[test]
    fn system_rules_protect_acl_facet_everywhere() {
        let store = system_acl_store();

        for (provider, field) in [
            ("*", ""),
            ("_", ""),
            ("_", "self.readonly"),
            ("git", ""),
            ("git", "branch"),
        ] {
            for action in [Action::Write, Action::Delete] {
                let d = store.evaluate(&req(action, provider, Some("acl"), field));
                assert!(
                    matches!(d, Decision::Deny { ref rule_id, .. } if rule_id == "acl.self.protect_acl"),
                    "expected protect_acl deny for {provider}:acl.{field} ({action:?}), got {d:?}"
                );
            }
            // Reads on `:acl` are allowed
            assert_eq!(
                store.evaluate(&req(Action::Read, provider, Some("acl"), field)),
                Decision::Allow
            );
        }
    }

    #[test]
    fn inspect_node_uses_unambiguous_underscore_rules_layout() {
        let store = AclStore::system();
        let self_acl = store.inspect_node("_", "");
        assert!(self_acl["_"]["rules"]["self"]["readonly"].is_object());
        assert_eq!(self_acl["_"]["rules"]["self"]["readonly"]["version"], 1);
        assert_eq!(self_acl["_"]["rules"]["self"]["readonly"]["effect"], "deny");

        let global_acl = store.inspect_node("*", "");
        assert!(global_acl["_"]["rules"]["self"]["protect_acl"].is_object());

        let empty = store.inspect_node("git", "");
        assert_eq!(empty, serde_json::json!({}));
    }

    #[test]
    fn parse_acl_table_supports_group_prototype_inheritance() {
        let toml_src = r#"
            [team._]
            version = 1
            principal = "*"
            action = ["write", "delete"]

            [team.protect_prod]
            effect = "deny"
            resource = ["deploy:put.**@~/ws/prod", "!deploy:put.notes@~/ws/prod"]

            [team.allow_read]
            effect = "allow"
            action = "read"
            resource = "deploy:*"
        "#;
        let val: toml::Value = toml::from_str(toml_src).unwrap();
        let rules = parse_acl_table(&val).unwrap();
        assert_eq!(rules.len(), 2);

        let mut store = AclStore::new();
        store.attach("deploy", "", rules);

        let mut r = req(Action::Write, "deploy", Some("comb:put"), "env.prod");
        r.path = Some("~/ws/prod/app");
        assert!(store.evaluate(&r).is_deny());

        // Negated exception inside same rule
        r.field = "notes";
        assert_eq!(store.evaluate(&r), Decision::Allow);

        // Outside path cascade
        r.field = "env.prod";
        r.path = Some("~/ws/dev");
        assert_eq!(store.evaluate(&r), Decision::Allow);
    }

    #[test]
    fn unsupported_version_fails_closed_at_parse_and_eval() {
        for bad_ver in [0, 2, 99] {
            let src = format!(
                r#"
                [g.r]
                version = {bad_ver}
                effect = "allow"
                principal = "*"
                action = "*"
                resource = "*"
                "#
            );
            let val: toml::Value = toml::from_str(&src).unwrap();
            let err = parse_acl_table(&val).unwrap_err();
            assert!(err.contains("unsupported policy version"), "{err}");
        }

        // Manually attached version = 2 rule also fails closed during evaluate!
        let mut store = AclStore::new();
        store.attach(
            "*",
            "",
            vec![PolicyRule {
                version: 2,
                group: "future".into(),
                name: "rule".into(),
                effect: "allow".into(),
                principal: vec!["*".into()],
                action: vec!["*".into()],
                resource: vec!["*".into()],
                conditions: vec![],
            }],
        );
        let d = store.evaluate(&req(Action::Read, "git", None, "branch"));
        assert!(matches!(d, Decision::Deny { ref rule_id, ref reason }
            if rule_id == "acl.future.rule" && reason.contains("unsupported policy version 2")));
    }

    #[test]
    fn explicit_deny_beats_allow_across_rules() {
        let mut store = AclStore::new();
        store.attach(
            "git",
            "",
            vec![
                PolicyRule {
                    version: 1,
                    group: "g".into(),
                    name: "allow_all".into(),
                    effect: "allow".into(),
                    principal: vec!["*".into()],
                    action: vec!["*".into()],
                    resource: vec!["git.**".into()],
                    conditions: vec![],
                },
                PolicyRule {
                    version: 1,
                    group: "g".into(),
                    name: "deny_branch".into(),
                    effect: "deny".into(),
                    principal: vec!["*".into()],
                    action: vec!["write".into()],
                    resource: vec!["git.branch".into()],
                    conditions: vec![],
                },
            ],
        );
        assert!(
            store
                .evaluate(&req(Action::Write, "git", None, "branch"))
                .is_deny()
        );
        assert_eq!(
            store.evaluate(&req(Action::Write, "git", None, "status")),
            Decision::Allow
        );
    }

    #[test]
    fn quoted_at_and_dot_in_keys_match_segment_aware() {
        let mut store = AclStore::new();
        store.attach(
            "p",
            "",
            vec![PolicyRule {
                version: 1,
                group: "q".into(),
                name: "quoted".into(),
                effect: "deny".into(),
                principal: vec!["*".into()],
                action: vec!["write".into()],
                resource: vec!["p:put['a.b']['user@host']@~/ws/prod".into()],
                conditions: vec![],
            }],
        );

        let mut r = req(Action::Write, "p", Some("comb:put"), "['a.b']['user@host']");
        r.path = Some("~/ws/prod/sub");
        assert!(store.evaluate(&r).is_deny());

        // Unquoted `a.b` is two segments, NOT `['a.b']`!
        r.field = "a.b['user@host']";
        assert_eq!(store.evaluate(&r), Decision::Allow);
    }

    #[test]
    fn brace_expansion_cap_fails_closed() {
        // 9 * 8 = 72 > 64
        let pat = "{a,b,c,d,e,f,g,h,i}:{1,2,3,4,5,6,7,8}";
        let err = CompiledResourcePattern::compile(pat).unwrap_err();
        assert!(err.contains("brace expansion cap (64) exceeded"), "{err}");

        // Attached manually -> fails closed on evaluate
        let mut store = AclStore::new();
        store.attach(
            "*",
            "",
            vec![PolicyRule {
                version: 1,
                group: "g".into(),
                name: "huge".into(),
                effect: "allow".into(),
                principal: vec!["*".into()],
                action: vec!["*".into()],
                resource: vec![pat.into()],
                conditions: vec![],
            }],
        );
        assert!(store.evaluate(&req(Action::Read, "a", None, "")).is_deny());
    }

    #[test]
    fn conditions_strict_undefined_and_non_bool_fail_closed() {
        // Typo / undefined variable in condition
        let mut store = AclStore::new();
        store.attach(
            "git",
            "",
            vec![PolicyRule {
                version: 1,
                group: "c".into(),
                name: "typo".into(),
                effect: "allow".into(),
                principal: vec!["*".into()],
                action: vec!["*".into()],
                resource: vec!["git.**".into()],
                conditions: vec!["nonexistent_var == 1".into()],
            }],
        );
        assert!(
            store
                .evaluate(&req(Action::Read, "git", None, "branch"))
                .is_deny()
        );

        // Non-boolean condition result ("yes", 1)
        let mut store2 = AclStore::new();
        store2.attach(
            "git",
            "",
            vec![PolicyRule {
                version: 1,
                group: "c".into(),
                name: "nonbool".into(),
                effect: "allow".into(),
                principal: vec!["*".into()],
                action: vec!["*".into()],
                resource: vec!["git.**".into()],
                conditions: vec!["'not_a_bool'".into()],
            }],
        );
        let d = store2.evaluate(&req(Action::Read, "git", None, "branch"));
        assert!(
            matches!(d, Decision::Deny { ref reason, .. } if reason.contains("must evaluate to bool"))
        );
    }

    #[test]
    fn peer_user_self_now_helpers_in_conditions_and_templated_fields() {
        let mut store = AclStore::new();
        store.attach(
            "secret",
            "",
            vec![PolicyRule {
                version: 1,
                group: "auth".into(),
                name: "same_uid".into(),
                effect: "{{ 'allow' if _.peer().uid == _.user().uid else 'deny' }}".into(),
                principal: vec!["*".into()],
                action: vec!["write".into()],
                resource: vec!["{{ _.self().provider }}.**".into()],
                conditions: vec![
                    "_.peer() is not none".into(),
                    "_.now().unix > 0".into(),
                    "_.self().action == 'write'".into(),
                ],
            }],
        );

        let mut r = req(Action::Write, "secret", None, "token");
        r.peer = Some(PeerInfo {
            uid: 501,
            gid: 20,
            groups: vec![20],
            pid: 1234,
            process: Some("comb".into()),
        });
        r.user = Some(UserInfo {
            uid: 501,
            name: Some("alice".into()),
            groups: vec![20],
        });
        assert_eq!(store.evaluate(&r), Decision::Allow);

        // Different UID -> templated effect resolves to 'deny'
        r.peer.as_mut().unwrap().uid = 502;
        assert!(store.evaluate(&r).is_deny());
    }

    #[test]
    fn acl_helper_delegates_and_detects_cycles_fail_closed() {
        // Non-cyclic delegation
        let mut store = AclStore::new();
        store.attach(
            "app",
            "",
            vec![
                PolicyRule {
                    version: 1,
                    group: "base".into(),
                    name: "is_admin".into(),
                    effect: "allow".into(),
                    principal: vec!["admin".into()],
                    action: vec!["*".into()],
                    resource: vec!["app.**".into()],
                    conditions: vec![],
                },
                PolicyRule {
                    version: 1,
                    group: "app".into(),
                    name: "require_admin".into(),
                    effect: "deny".into(),
                    principal: vec!["*".into()],
                    action: vec!["write".into()],
                    resource: vec!["app.**".into()],
                    conditions: vec!["_.acl('base.is_admin') != 'allow'".into()],
                },
            ],
        );
        let mut r = req(Action::Write, "app", None, "cfg");
        r.principal = "admin";
        assert_eq!(store.evaluate(&r), Decision::Allow);
        r.principal = "guest";
        assert!(store.evaluate(&r).is_deny());

        // Cyclic delegation: a -> b -> a must fail closed!
        let mut cyclic = AclStore::new();
        cyclic.attach(
            "app",
            "",
            vec![
                PolicyRule {
                    version: 1,
                    group: "cyc".into(),
                    name: "a".into(),
                    effect: "allow".into(),
                    principal: vec!["*".into()],
                    action: vec!["*".into()],
                    resource: vec!["app.**".into()],
                    conditions: vec!["_.acl('cyc.b') == 'allow'".into()],
                },
                PolicyRule {
                    version: 1,
                    group: "cyc".into(),
                    name: "b".into(),
                    effect: "allow".into(),
                    principal: vec!["*".into()],
                    action: vec!["*".into()],
                    resource: vec!["app.**".into()],
                    conditions: vec!["_.acl('cyc.a') == 'allow'".into()],
                },
            ],
        );
        let d = cyclic.evaluate(&req(Action::Read, "app", None, "x"));
        assert!(
            matches!(d, Decision::Deny { ref reason, .. } if reason.contains("cycle detected")),
            "expected cycle deny, got {d:?}"
        );
    }

    #[test]
    fn default_deny_hook_works_when_no_rule_matches() {
        let store = AclStore::new();
        let r = req(Action::Read, "git", None, "branch");
        assert_eq!(store.evaluate(&r), Decision::Allow);
        assert!(
            store
                .evaluate_with_default(&r, DefaultPolicy::Deny)
                .is_deny()
        );
    }
}
