//! Sandboxed MiniJinja evaluator for `:acl` policy rules and `conditions`.
//!
//! - Zero I/O, zero `_.exec`, zero `comb.*`.
//! - `UndefinedBehavior::Strict`: any undefined variable or attribute is a fail-closed error.
//! - `conditions` must evaluate to a genuine boolean (`ValueKind::Bool`); non-bool fails closed.
//! - Static fast-path: fields without `{{` / `{%` never touch MiniJinja.
//! - Lazy helpers on `_`: `_.self()`, `_.peer()`, `_.user()`, `_.now()`, `_.acl(rule_id)` with
//!   visited-set cycle detection.

use super::matcher::{
    CompiledResourcePattern, glob_match, matches_resource_list, normalize_facet,
};
use super::{AclRequest, AclStoreInner, Action, Effect, PeerInfo, SUPPORTED_VERSION, StoredRule, UserInfo};
use minijinja::value::{Enumerator, Object, ObjectRepr, Value as MjValue, ValueKind};
use minijinja::{AutoEscape, Environment, Error, ErrorKind, State, UndefinedBehavior};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};

/// Maximum MiniJinja fuel per ACL rule evaluation.
const ACL_FUEL: u64 = 100_000;

static ACL_ENV: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_fuel(Some(ACL_FUEL));
    env.set_auto_escape_callback(|_| AutoEscape::None);
    env
});

/// Whether a string contains MiniJinja template delimiters (`{{` or `{%`).
pub fn is_template(s: &str) -> bool {
    s.contains("{{") || s.contains("{%")
}

/// Owned snapshot of an [`AclRequest`] constructed lazily only when MiniJinja evaluation is needed.
#[derive(Debug, Clone)]
pub(crate) struct OwnedAclRequest {
    pub principal: String,
    pub action: Action,
    pub provider: String,
    pub facet: Option<String>,
    pub canonical_facet: Option<String>,
    pub field: String,
    pub key: String,
    pub path: Option<String>,
    pub peer: Option<PeerInfo>,
    pub user: Option<UserInfo>,
}

impl OwnedAclRequest {
    pub fn from_req(req: &AclRequest<'_>) -> Self {
        let canonical_facet = req.facet.map(|f| normalize_facet(f).into_owned());
        let key = req.canonical_key();
        Self {
            principal: req.principal.to_string(),
            action: req.action,
            provider: req.provider.to_string(),
            facet: req.facet.map(str::to_string),
            canonical_facet,
            field: req.field.to_string(),
            key,
            path: req.path.map(str::to_string),
            peer: req.peer.clone(),
            user: req.user.clone(),
        }
    }

    pub fn as_request(&self) -> AclRequest<'_> {
        AclRequest {
            principal: &self.principal,
            action: self.action,
            provider: &self.provider,
            facet: self.facet.as_deref(),
            field: &self.field,
            path: self.path.as_deref(),
            peer: self.peer.clone(),
            user: self.user.clone(),
        }
    }
}

/// Shared state for `_` methods during a single ACL evaluation.
struct AclEvalState {
    req: OwnedAclRequest,
    store: Arc<AclStoreInner>,
    visited: Arc<Mutex<HashSet<String>>>,
}

/// The `_` object exposed inside sandboxed ACL templates and `conditions`.
#[derive(Clone)]
struct AclUnderscore {
    state: Arc<AclEvalState>,
}

impl std::fmt::Debug for AclUnderscore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AclUnderscore").finish()
    }
}

impl Object for AclUnderscore {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Map
    }

    fn get_value(self: &Arc<Self>, _key: &MjValue) -> Option<MjValue> {
        None
    }

    fn enumerate(self: &Arc<Self>) -> Enumerator {
        Enumerator::Empty
    }

    fn call_method(
        self: &Arc<Self>,
        _state: &mut State<'_, '_>,
        method: &str,
        args: &[MjValue],
    ) -> Result<MjValue, Error> {
        match method {
            "self" => {
                if !args.is_empty() {
                    return Err(acl_err("_.self(): takes no arguments"));
                }
                let r = &self.state.req;
                Ok(minijinja::context! {
                    key => r.key.as_str(),
                    provider => r.provider.as_str(),
                    facet => r.canonical_facet.as_deref(),
                    field => r.field.as_str(),
                    path => r.path.as_deref(),
                    principal => r.principal.as_str(),
                    action => r.action.as_str(),
                })
            }
            "peer" => {
                if !args.is_empty() {
                    return Err(acl_err("_.peer(): takes no arguments"));
                }
                match &self.state.req.peer {
                    Some(p) => Ok(minijinja::context! {
                        uid => p.uid,
                        gid => p.gid,
                        groups => p.groups.clone(),
                        pid => p.pid,
                        process => p.process.as_deref(),
                    }),
                    None => Ok(MjValue::from(())),
                }
            }
            "user" => {
                if !args.is_empty() {
                    return Err(acl_err("_.user(): takes no arguments"));
                }
                let u = match &self.state.req.user {
                    Some(u) => u.clone(),
                    None => current_process_user(),
                };
                Ok(minijinja::context! {
                    uid => u.uid,
                    name => u.name,
                    groups => u.groups,
                })
            }
            "now" => {
                if !args.is_empty() {
                    return Err(acl_err("_.now(): takes no arguments"));
                }
                let ts = jiff::Timestamp::now();
                let utc = ts.to_zoned(jiff::tz::TimeZone::UTC);
                let weekday = format!("{:?}", utc.weekday()).to_lowercase();
                Ok(minijinja::context! {
                    unix => ts.as_second(),
                    iso => ts.to_string(),
                    hour => utc.hour(),
                    weekday => weekday,
                })
            }
            "acl" => {
                if args.len() != 1 {
                    return Err(acl_err("_.acl(rule_id): expects 1 string argument"));
                }
                let Some(rule_id) = args[0].as_str() else {
                    return Err(acl_err("_.acl(rule_id): rule_id must be a string"));
                };
                let target_id = rule_id.strip_prefix("acl.").unwrap_or(rule_id);

                // Cycle check.
                {
                    let mut visited = self
                        .state
                        .visited
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if !visited.insert(target_id.to_string()) {
                        return Err(acl_err(format!(
                            "_.acl('{rule_id}'): cycle detected in ACL evaluation"
                        )));
                    }
                }
                struct VisitedGuard {
                    visited: Arc<Mutex<HashSet<String>>>,
                    key: String,
                }
                impl Drop for VisitedGuard {
                    fn drop(&mut self) {
                        self.visited
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .remove(&self.key);
                    }
                }
                let _guard = VisitedGuard {
                    visited: self.state.visited.clone(),
                    key: target_id.to_string(),
                };

                let Some(target_rule) = self.state.store.find_rule(target_id) else {
                    return Ok(MjValue::from(()));
                };

                let req = self.state.req.as_request();
                match evaluate_rule(
                    target_rule,
                    &req,
                    &self.state.store,
                    Some(self.state.visited.clone()),
                ) {
                    Ok(Some(Effect::Allow)) => Ok(MjValue::from("allow")),
                    Ok(Some(Effect::Deny)) => Ok(MjValue::from("deny")),
                    Ok(None) => Ok(MjValue::from(())),
                    Err(e) => Err(acl_err(e)),
                }
            }
            other => Err(acl_err(format!(
                "_.{other}() is not available in ACL expressions"
            ))),
        }
    }
}

fn acl_err(msg: impl Into<std::borrow::Cow<'static, str>>) -> Error {
    Error::new(ErrorKind::InvalidOperation, msg)
}

fn build_context(
    req: &AclRequest<'_>,
    store: &Arc<AclStoreInner>,
    visited: Arc<Mutex<HashSet<String>>>,
) -> MjValue {
    let state = Arc::new(AclEvalState {
        req: OwnedAclRequest::from_req(req),
        store: store.clone(),
        visited,
    });
    let underscore = MjValue::from_object(AclUnderscore { state });
    let mut map = std::collections::BTreeMap::new();
    map.insert("_", underscore);
    MjValue::from(map)
}

/// Evaluate a single [`StoredRule`] against `req`.
///
/// Returns:
/// - `Ok(Some(Effect))` if the rule matched
/// - `Ok(None)` if the rule did not match
/// - `Err(reason)` on any version, parse, render, undefined, non-bool, or cycle error (fail-closed!)
pub(crate) fn evaluate_rule(
    stored: &StoredRule,
    req: &AclRequest<'_>,
    store: &Arc<AclStoreInner>,
    visited: Option<Arc<Mutex<HashSet<String>>>>,
) -> Result<Option<Effect>, String> {
    let rule = &stored.rule;
    let short_id = format!("{}.{}", rule.group, rule.name);

    // 1. Mandatory static version check — always fail-closed on unsupported versions.
    if rule.version != SUPPORTED_VERSION {
        return Err(format!(
            "acl.{short_id}: unsupported policy version {} (supported: {SUPPORTED_VERSION})",
            rule.version
        ));
    }

    // Check any pre-compilation error recorded when attaching a manually constructed rule.
    if let Some(err) = &stored.compile_error {
        return Err(format!("acl.{short_id}: {err}"));
    }

    // Lazily build MiniJinja context only if any field or condition requires it.
    let mut ctx_slot: Option<MjValue> = None;
    let make_ctx = || {
        let v = visited.clone().unwrap_or_else(|| {
            let mut set = HashSet::new();
            set.insert(short_id.clone());
            Arc::new(Mutex::new(set))
        });
        build_context(req, store, v)
    };

    // 2. Principal match.
    let principal_matched = match &stored.static_principals {
        Some(list) => list.iter().any(|p| glob_match(p, req.principal)),
        None => {
            let mut hit = false;
            for raw in &rule.principal {
                let pat = if is_template(raw) {
                    let ctx = ctx_slot.get_or_insert_with(make_ctx);
                    ACL_ENV
                        .render_str(raw, &*ctx)
                        .map_err(|e| format!("acl.{short_id}: principal render error: {e}"))?
                } else {
                    raw.clone()
                };
                if glob_match(pat.trim(), req.principal) {
                    hit = true;
                    break;
                }
            }
            hit
        }
    };
    if !principal_matched {
        return Ok(None);
    }

    // 3. Action match.
    let action_matched = match &stored.static_actions {
        Some(list) => list.iter().any(|a| a.matches(req.action)),
        None => {
            let mut hit = false;
            for raw in &rule.action {
                let rendered = if is_template(raw) {
                    let ctx = ctx_slot.get_or_insert_with(make_ctx);
                    ACL_ENV
                        .render_str(raw, &*ctx)
                        .map_err(|e| format!("acl.{short_id}: action render error: {e}"))?
                } else {
                    raw.clone()
                };
                let parsed = Action::parse(rendered.trim())
                    .ok_or_else(|| format!("acl.{short_id}: invalid action '{}'", rendered.trim()))?;
                if parsed.matches(req.action) {
                    hit = true;
                    break;
                }
            }
            hit
        }
    };
    if !action_matched {
        return Ok(None);
    }

    // 4. Resource match (with gitignore-style `!` negation within this rule).
    let resource_matched = match &stored.static_resources {
        Some(compiled) => {
            matches_resource_list(compiled, req.provider, req.facet, req.field, req.path)
        }
        None => {
            let mut compiled = Vec::with_capacity(rule.resource.len());
            for raw in &rule.resource {
                let rendered = if is_template(raw) {
                    let ctx = ctx_slot.get_or_insert_with(make_ctx);
                    ACL_ENV
                        .render_str(raw, &*ctx)
                        .map_err(|e| format!("acl.{short_id}: resource render error: {e}"))?
                } else {
                    raw.clone()
                };
                let pat = CompiledResourcePattern::compile(rendered.trim())
                    .map_err(|e| format!("acl.{short_id}: {e}"))?;
                compiled.push(pat);
            }
            matches_resource_list(&compiled, req.provider, req.facet, req.field, req.path)
        }
    };
    if !resource_matched {
        return Ok(None);
    }

    // 5. Conditions (ANDed together; strict undefined; must return ValueKind::Bool).
    for cond in &rule.conditions {
        let expr = ACL_ENV
            .compile_expression(cond)
            .map_err(|e| format!("acl.{short_id}: condition syntax error in '{cond}': {e}"))?;
        let ctx = ctx_slot.get_or_insert_with(make_ctx);
        let val = expr
            .eval(&*ctx)
            .map_err(|e| format!("acl.{short_id}: condition error in '{cond}': {e}"))?;
        if val.kind() != ValueKind::Bool {
            return Err(format!(
                "acl.{short_id}: condition '{cond}' must evaluate to bool, got {:?}",
                val.kind()
            ));
        }
        if !val.is_true() {
            return Ok(None);
        }
    }

    // 6. Effect resolution.
    let effect = match stored.static_effect {
        Some(eff) => eff,
        None => {
            let ctx = ctx_slot.get_or_insert_with(make_ctx);
            let rendered = ACL_ENV
                .render_str(&rule.effect, &*ctx)
                .map_err(|e| format!("acl.{short_id}: effect render error: {e}"))?;
            Effect::parse(rendered.trim())
                .ok_or_else(|| format!("acl.{short_id}: invalid effect '{}'", rendered.trim()))?
        }
    };

    Ok(Some(effect))
}

/// Lazily query the current process user (`uid`, `name`, `groups`) via POSIX APIs.
pub fn current_process_user() -> UserInfo {
    // SAFETY: `geteuid` and `getegid` are always safe to call and have no preconditions.
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };

    let name = lookup_username(uid);
    let mut groups = lookup_groups();
    if !groups.contains(&gid) {
        groups.insert(0, gid);
    }

    UserInfo { uid, name, groups }
}

fn lookup_username(uid: u32) -> Option<String> {
    let mut buf = vec![0u8; 1024];
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: `getpwuid_r` writes into our stack `pwd` and heap `buf` with bounded length.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    // SAFETY: `result` is non-null and points to initialized `pwd`; `pw_name` is a NUL-terminated C string.
    let pwd = unsafe { pwd.assume_init() };
    if pwd.pw_name.is_null() {
        return None;
    }
    let cstr = unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) };
    cstr.to_str().ok().map(str::to_string)
}

fn lookup_groups() -> Vec<u32> {
    // SAFETY: calling `getgroups(0, null)` returns the number of supplementary groups.
    let n = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    if n <= 0 {
        return Vec::new();
    }
    let mut gids = vec![0 as libc::gid_t; n as usize];
    // SAFETY: `gids` has capacity `n` matching the length passed to `getgroups`.
    let actual = unsafe { libc::getgroups(n, gids.as_mut_ptr()) };
    if actual <= 0 {
        return Vec::new();
    }
    gids.truncate(actual as usize);
    gids
}
