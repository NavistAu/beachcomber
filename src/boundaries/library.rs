//! Dynamic library loader boundary trait.
//!
//! The seam between `_.plugin()` (`crate::engine::PluginSet`) and the real
//! `libloading` crate. Every call into a plugin symbol goes through
//! [`call_symbol`], whether `dlsym` found it (`LibloadingLoadedLibrary`) or the
//! compiled-in table did (`crate::plugin::StaticLibrary`); the engine only
//! calls the safe `LoadedLibrary` trait method.

#[cfg_attr(test, mockall::automock)]
pub trait LibraryLoader: Send + Sync {
    fn load(&self, path: String) -> Result<Box<dyn LoadedLibrary>, String>;
}

/// A successfully loaded plugin library.
#[cfg_attr(test, mockall::automock)]
pub trait LoadedLibrary: Send + Sync {
    /// Call a plugin symbol `fn(*const c_char) -> *const c_char`: `input` is a
    /// NUL-terminated JSON array, the result a JSON value owned by the library.
    /// Each failure (symbol not found, input holding a NUL byte, NULL return,
    /// non-UTF-8 output) is its own `Err` message.
    fn call_json(&self, symbol: String, input: String) -> Result<String, String>;
    /// Which loaded image this is: the `dlopen` handle (every load uses the same
    /// flags, as macOS encodes them in the handle), which the system
    /// returns again for a file it already holds, whatever name reached it.
    fn identity(&self) -> usize;
}

// ── Real implementation ───────────────────────────────────────────────────────

pub struct LibloadingLoader;

impl LibraryLoader for LibloadingLoader {
    fn load(&self, path: String) -> Result<Box<dyn LoadedLibrary>, String> {
        // SAFETY: We trust the caller to supply a valid library path.
        let lib = unsafe { libloading::os::unix::Library::new(&path) }
            .map_err(|e| format!("failed to load library '{}': {}", path, e))?;
        // The handle names the image: `dlopen` returns the same one for a file
        // it already holds. `into_raw`/`from_raw` read it without closing.
        let handle = lib.into_raw();
        let image = handle as usize;
        // SAFETY: `handle` came from `into_raw` just above and is used once.
        let lib = unsafe { libloading::os::unix::Library::from_raw(handle) };
        Ok(Box::new(LibloadingLoadedLibrary {
            lib: std::sync::Mutex::new(libloading::Library::from(lib)),
            image,
        }))
    }
}

/// The loader the daemon's plugins go through: a library loads only when the trust registry
/// holds an approval of its exact content, wherever it lives (the config directory's `plugins/`
/// included). What loads is the content that was checked: the bytes read and hashed are written
/// to a private copy named by their hash, and that copy is opened, so a library swapped on disk
/// after the check is not what runs. A changed or new library is refused, with a `warn` in the
/// daemon's log and the call's error naming `comb trust <path>`.
///
/// shortcut: the copy lives in another directory, so a library that finds its own dependencies
/// by `@loader_path`/`$ORIGIN` does not find them; resolve those against the approved path if a
/// plugin needs it.
pub struct TrustedLoader {
    /// The trust registry (`crate::trust::registry_path`).
    pub registry: std::path::PathBuf,
    /// Where approved content is copied to be opened.
    pub copies: std::path::PathBuf,
}

impl TrustedLoader {
    /// comb's registry, and copies in `plugins/` beside it.
    pub fn new() -> Self {
        let registry = crate::trust::registry_path();
        let copies = registry
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .join("plugins");
        Self { registry, copies }
    }

    /// The private copy of approved content `bytes`, whose hash is `sha256`, written if missing.
    fn copy_of(
        &self,
        sha256: &str,
        bytes: &[u8],
        ext: &str,
    ) -> std::io::Result<std::path::PathBuf> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.copies)?;
        let copy = self.copies.join(format!("{sha256}.{ext}"));
        if std::fs::read(&copy).is_ok_and(|held| held == bytes) {
            return Ok(copy);
        }
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .copies
            .join(format!(".{sha256}.{}.{seq}", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            use std::os::unix::fs::PermissionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o500))?;
            std::fs::rename(&tmp, &copy)?;
            Ok(())
        })();
        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(copy)
    }
}

impl Default for TrustedLoader {
    fn default() -> Self {
        Self::new()
    }
}

static REFUSED_PLUGINS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, (String, u64)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

/// Plugins refused by [`TrustedLoader`] since daemon start (path, sha256, byte size).
pub fn refused_plugins() -> Vec<(std::path::PathBuf, String, u64)> {
    REFUSED_PLUGINS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .map(|(p, (sha, size))| (p.clone(), sha.clone(), *size))
        .collect()
}

impl LibraryLoader for TrustedLoader {
    fn load(&self, path: String) -> Result<Box<dyn LoadedLibrary>, String> {
        let registry = crate::trust::Registry::load(&self.registry)
            .map_err(|e| format!("the trust registry {}: {e}", self.registry.display()))?;
        let read = registry
            .open(&path)
            .map_err(|e| format!("failed to load library '{path}': {e}"))?;
        let why = match &read.standing {
            crate::trust::Standing::Approved => None,
            crate::trust::Standing::New => Some("not trusted"),
            crate::trust::Standing::Changed(_) => Some("changed since it was trusted"),
        };
        if let Some(why) = why {
            if let Ok(mut refused) = REFUSED_PLUGINS.lock() {
                refused.insert(
                    read.path.clone(),
                    (read.sha256.clone(), read.bytes.len() as u64),
                );
            }
            let shown = libbeachcomber::path::Home::from_env().compact(&path);
            let msg = format!("{why}: comb trust {shown}");
            tracing::warn!("{msg}");
            return Err(msg);
        }
        if let Ok(mut refused) = REFUSED_PLUGINS.lock() {
            refused.remove(&read.path);
        }
        let ext = std::path::Path::new(&path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("so");
        let copy = self
            .copy_of(&read.sha256, &read.bytes, ext)
            .map_err(|e| format!("failed to load library '{path}': {e}"))?;
        LibloadingLoader.load(copy.to_string_lossy().into_owned())
    }
}

/// Holds a loaded `libloading::Library` behind a `Mutex`, which serialises
/// calls into it: a plugin is never entered by two threads at once.
pub struct LibloadingLoadedLibrary {
    lib: std::sync::Mutex<libloading::Library>,
    image: usize,
}

impl LoadedLibrary for LibloadingLoadedLibrary {
    fn identity(&self) -> usize {
        self.image
    }

    fn call_json(&self, symbol: String, input: String) -> Result<String, String> {
        let c_symbol = std::ffi::CString::new(symbol.as_str())
            .map_err(|_| "the symbol name contains a NUL byte".to_string())?;
        let lib = self
            .lib
            .lock()
            .map_err(|_| "the library lock is poisoned".to_string())?;
        // The lock is held across the call and the copy out of the returned
        // string: that is what keeps "valid until the next call into the same
        // library" true, since no other call can start before we have copied.
        // SAFETY: symbol lookup is unsafe; we trust the plugin contract.
        let f: libloading::Symbol<JsonFn> = unsafe { lib.get(c_symbol.to_bytes_with_nul()) }
            .map_err(|_| "symbol not found".to_string())?;
        call_symbol(*f, input)
    }
}

/// A plugin symbol: `const char* symbol(const char* input)`, the plugin
/// author's contract ([`crate::engine::PluginSet`]).
pub type JsonFn = unsafe extern "C" fn(*const std::os::raw::c_char) -> *const std::os::raw::c_char;

/// Call the plugin symbol `f` with `input`, a JSON array: the one way every
/// plugin call is made, a library's (found by `dlsym`) and a compiled-in
/// one's ([`crate::plugin::StaticLibrary`]) alike. The input goes in as a
/// NUL-terminated string; `NULL` back is failure; what comes back otherwise is
/// copied out as strict UTF-8 before this returns, so the caller decides how
/// long the symbol's own string must live. A panic cannot unwind out of an
/// `extern "C"` function (it aborts the process), so there is nothing to
/// catch.
pub fn call_symbol(f: JsonFn, input: String) -> Result<String, String> {
    let c_input =
        std::ffi::CString::new(input).map_err(|_| "the input contains a NUL byte".to_string())?;
    // SAFETY: `f` is a plugin symbol, which takes a NUL-terminated string and
    // returns NULL or one: the contract we trust it to keep.
    let ptr = unsafe { f(c_input.as_ptr()) };
    if ptr.is_null() {
        return Err("returned NULL".to_string());
    }
    // Strict UTF-8, as everywhere in this boundary.
    // SAFETY: a non-NULL return is a NUL-terminated string, valid until the
    // next call into the same library, which cannot start before this copy.
    unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_str()
        .map(str::to_string)
        .map_err(|_| "returned output that is not UTF-8".to_string())
}
