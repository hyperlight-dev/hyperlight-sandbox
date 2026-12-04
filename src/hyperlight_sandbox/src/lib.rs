//! High-level host library for running sandbox guests across multiple backends.

extern crate alloc;

pub mod cap_fs;
pub mod http;
pub mod network;
pub mod runtime;
#[cfg(feature = "test-utils")]
pub mod test_utils;
pub mod tools;

use std::path::{Path, PathBuf};

use anyhow::Result;
pub use cap_fs::{
    CapFs, DescriptorFlags, DescriptorStat, DescriptorType, Dir, DirPerms, FilePerms,
    FilesystemLimits, FsError, OpenFlags,
};
pub use hyperlight_host::HyperlightError;
pub use network::{HttpMethod, MethodFilter, NetworkPermission, NetworkPermissions};
use serde::{Deserialize, Serialize};
pub use tools::{ArgType, ToolRegistry, ToolSchema};

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Default guest heap size in bytes (platform-dependent).
#[cfg(windows)]
pub const DEFAULT_HEAP_SIZE: u64 = 400 * 1024 * 1024;
#[cfg(not(windows))]
pub const DEFAULT_HEAP_SIZE: u64 = 25 * 1024 * 1024;

/// Default guest stack / scratch size in bytes (platform-dependent).
#[cfg(windows)]
pub const DEFAULT_STACK_SIZE: u64 = 200 * 1024 * 1024;
#[cfg(not(windows))]
pub const DEFAULT_STACK_SIZE: u64 = 35 * 1024 * 1024;

/// Configuration for building a sandbox guest.
#[derive(Debug, Clone)]
pub struct SandboxConfig {
    /// Path to the AOT-compiled Wasm component (e.g. `python-sandbox.aot`).
    pub module_path: String,
    /// Guest heap budget in bytes, added to `stack_size` for shared scratch memory.
    pub heap_size: u64,
    /// Guest stack budget in bytes, added to `heap_size` for shared scratch memory.
    pub stack_size: u64,
}

impl SandboxConfig {
    /// Combined heap and stack budget, rounded up to the host and guest page size.
    pub fn scratch_size(&self) -> Result<usize> {
        let size = self
            .heap_size
            .checked_add(self.stack_size)
            .ok_or_else(|| anyhow::anyhow!("combined guest heap and stack size overflows u64"))?;
        let size = usize::try_from(size)
            .map_err(|_| anyhow::anyhow!("guest scratch size exceeds the host address space"))?;
        // Guest pages are 4 KiB; the host can require larger pages.
        size.checked_next_multiple_of(page_size::get().max(4096))
            .ok_or_else(|| anyhow::anyhow!("page-aligned guest scratch size overflows usize"))
    }
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            module_path: String::new(),
            heap_size: DEFAULT_HEAP_SIZE,
            stack_size: DEFAULT_STACK_SIZE,
        }
    }
}

// ---------------------------------------------------------------------------
// Execution result
// ---------------------------------------------------------------------------

/// The result of executing code inside the sandbox.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

// ---------------------------------------------------------------------------
// Snapshot
// ---------------------------------------------------------------------------

pub struct Snapshot<T> {
    kind: &'static str,
    snapshot: std::sync::Arc<T>,
}

impl<T> Clone for Snapshot<T> {
    fn clone(&self) -> Self {
        Self {
            kind: self.kind,
            snapshot: self.snapshot.clone(),
        }
    }
}

impl<T> Snapshot<T> {
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub fn new(kind: &'static str, snapshot: std::sync::Arc<T>) -> Self {
        Self { kind, snapshot }
    }

    pub fn snapshot(&self) -> &std::sync::Arc<T> {
        &self.snapshot
    }
}

// ---------------------------------------------------------------------------
// Guest traits
// ---------------------------------------------------------------------------

/// An independently owned handle for interrupting guest execution.
///
/// Host callbacks are not interrupted. After an interruption, restore a
/// snapshot before reusing the sandbox.
#[derive(Clone)]
pub struct InterruptHandle {
    inner: std::sync::Arc<dyn hyperlight_host::hypervisor::InterruptHandle>,
}

impl InterruptHandle {
    pub fn new(inner: std::sync::Arc<dyn hyperlight_host::hypervisor::InterruptHandle>) -> Self {
        Self { inner }
    }

    /// Request interruption, returning whether the vCPU was running.
    ///
    /// This may block until the running vCPU stops. A false return during a
    /// host callback can still leave cancellation pending until it returns.
    /// A request just before guest entry can be missed; callers can retry.
    pub fn kill(&self) -> bool {
        self.inner.kill()
    }
}

pub trait Guest: Sized {
    type Sandbox: GuestSandbox;
    fn build(
        self,
        config: SandboxConfig,
        tools: ToolRegistry,
        network: std::sync::Arc<std::sync::Mutex<NetworkPermissions>>,
        fs: std::sync::Arc<std::sync::Mutex<CapFs>>,
    ) -> Result<Self::Sandbox>;
}

pub trait GuestSandbox: Send {
    type SnapshotData: Send + Sync + 'static;
    /// Execute guest code.
    ///
    /// Output file contents under `/output` persist across executions, but open
    /// guest file handles are reset before each execution. Input files are
    /// read-only and managed by the host.
    fn run(&mut self, code: &str) -> Result<ExecutionResult>;
    /// Capture a snapshot of the guest runtime state.
    fn snapshot(&mut self) -> Result<Snapshot<Self::SnapshotData>>;
    /// Restore a previously captured guest runtime state.
    fn restore(&mut self, snapshot: &Snapshot<Self::SnapshotData>) -> Result<()>;
    /// Obtain an independently owned interruption handle.
    fn interrupt_handle(&self) -> Result<InterruptHandle> {
        anyhow::bail!("guest backend does not support interruption")
    }
}

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

pub struct Sandbox<G: Guest> {
    inner: G::Sandbox,
    network: std::sync::Arc<std::sync::Mutex<NetworkPermissions>>,
    fs: std::sync::Arc<std::sync::Mutex<CapFs>>,
}

impl<G: Guest> Sandbox<G> {
    /// Create a sandbox without filesystem access.
    pub fn new(guest: G, config: SandboxConfig, tools: ToolRegistry) -> Result<Self> {
        let network = std::sync::Arc::new(std::sync::Mutex::new(NetworkPermissions::new()));
        let fs = std::sync::Arc::new(std::sync::Mutex::new(CapFs::new()));
        let inner = guest.build(config, tools, network.clone(), fs.clone())?;
        Ok(Self { inner, network, fs })
    }

    /// Create a sandbox with a read-only input directory.
    pub fn with_input(
        guest: G,
        config: SandboxConfig,
        tools: ToolRegistry,
        input_dir: impl AsRef<Path>,
    ) -> Result<Self> {
        let network = std::sync::Arc::new(std::sync::Mutex::new(NetworkPermissions::new()));
        let fs = CapFs::new().with_input(input_dir)?;
        let fs = std::sync::Arc::new(std::sync::Mutex::new(fs));
        let inner = guest.build(config, tools, network.clone(), fs.clone())?;
        Ok(Self { inner, network, fs })
    }

    /// Execute guest code.
    ///
    /// Output file contents under `/output` persist across runs until a snapshot
    /// is restored, but open guest file handles are reset before each run. Input
    /// files are read-only and managed by the host.
    pub fn run(&mut self, code: &str) -> Result<ExecutionResult> {
        self.inner.run(code)
    }

    pub fn interrupt_handle(&self) -> Result<InterruptHandle> {
        self.inner.interrupt_handle()
    }

    pub fn snapshot(&mut self) -> Result<Snapshot<<G::Sandbox as GuestSandbox>::SnapshotData>> {
        self.inner.snapshot()
    }

    pub fn restore(
        &mut self,
        snapshot: &Snapshot<<G::Sandbox as GuestSandbox>::SnapshotData>,
    ) -> Result<()> {
        self.inner.restore(snapshot)?;
        self.fs
            .lock()
            .map_err(|_| anyhow::anyhow!("filesystem mutex poisoned during snapshot restore"))?
            .clear_output_files()
    }

    /// List top-level filenames in the output directory (without reading contents).
    ///
    /// Nested files written through host-side backend bridges are not included.
    pub fn get_output_files(&self) -> Result<Vec<String>> {
        Ok(self
            .fs
            .lock()
            .map_err(|_| anyhow::anyhow!("filesystem mutex poisoned"))?
            .get_output_files())
    }

    /// Return the host filesystem path of the output directory, if configured.
    pub fn output_path(&self) -> Result<Option<std::path::PathBuf>> {
        Ok(self
            .fs
            .lock()
            .map_err(|_| anyhow::anyhow!("filesystem mutex poisoned"))?
            .output_path()
            .map(|p| p.to_path_buf()))
    }

    pub fn allow_domain(&mut self, target: &str, methods: impl Into<MethodFilter>) -> Result<()> {
        self.network
            .lock()
            .map_err(|_| anyhow::anyhow!("network mutex poisoned"))?
            .allow_domain(target, methods)
    }
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

/// Typestate marker indicating no guest backend has been selected yet.
/// Prevents calling `.build()` before `.guest(...)`.
pub struct NoGuest;

/// Builder for constructing a [`Sandbox`].
///
/// ```rust,ignore
/// let sandbox = SandboxBuilder::new()
///     .module_path("guest.aot")
///     .output_dir("/tmp/sandbox-out")
///     .guest(Wasm)
///     .build()?;
/// ```
pub struct SandboxBuilder<G = NoGuest> {
    guest: G,
    config: SandboxConfig,
    tools: ToolRegistry,
    input_dir: Option<PathBuf>,
    output_dir: Option<(PathBuf, DirPerms, FilePerms)>,
    temp_output: bool,
    filesystem_limits: FilesystemLimits,
}

impl SandboxBuilder<NoGuest> {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Default for SandboxBuilder<NoGuest> {
    fn default() -> Self {
        Self {
            guest: NoGuest,
            config: SandboxConfig::default(),
            tools: ToolRegistry::default(),
            input_dir: None,
            output_dir: None,
            temp_output: false,
            filesystem_limits: FilesystemLimits::default(),
        }
    }
}

impl<G> SandboxBuilder<G> {
    pub fn module_path(mut self, module_path: impl Into<String>) -> Self {
        self.config.module_path = module_path.into();
        self
    }

    pub fn heap_size(mut self, heap_size: u64) -> Self {
        self.config.heap_size = heap_size;
        self
    }

    pub fn stack_size(mut self, stack_size: u64) -> Self {
        self.config.stack_size = stack_size;
        self
    }

    pub fn with_tools(mut self, tools: ToolRegistry) -> Self {
        self.tools = tools;
        self
    }

    pub fn tool_typed<T, F>(mut self, name: &str, handler: F) -> Self
    where
        T: serde::de::DeserializeOwned + Send + 'static,
        F: Fn(T) -> Result<serde_json::Value> + Send + Sync + 'static,
    {
        self.tools.register_typed::<T, F>(name, handler);
        self
    }

    /// Set the host directory exposed as the read-only `/input` preopen.
    pub fn input_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.input_dir = Some(path.into());
        self
    }

    /// Set the host directory exposed as the writable `/output` preopen,
    /// with explicit permissions. Without this, output uses a temp directory
    /// with full read-write access.
    pub fn output_dir(
        mut self,
        path: impl Into<PathBuf>,
        dir_perms: DirPerms,
        file_perms: FilePerms,
    ) -> Self {
        self.output_dir = Some((path.into(), dir_perms, file_perms));
        self
    }

    /// Enable a temporary writable `/output` directory. Ignored when an
    /// explicit `output_dir` is set.
    pub fn temp_output(mut self) -> Self {
        self.temp_output = true;
        self
    }

    /// Configure logical resource limits for the writable filesystem.
    pub fn filesystem_limits(mut self, limits: FilesystemLimits) -> Self {
        self.filesystem_limits = limits;
        self
    }
}

impl SandboxBuilder<NoGuest> {
    pub fn guest<G>(self, guest: G) -> SandboxBuilder<G>
    where
        G: Guest,
    {
        SandboxBuilder {
            guest,
            config: self.config,
            tools: self.tools,
            input_dir: self.input_dir,
            output_dir: self.output_dir,
            temp_output: self.temp_output,
            filesystem_limits: self.filesystem_limits,
        }
    }
}

impl<G> SandboxBuilder<G>
where
    G: Guest,
{
    pub fn build(self) -> Result<Sandbox<G>> {
        let network = std::sync::Arc::new(std::sync::Mutex::new(NetworkPermissions::new()));
        let mut vfs = CapFs::with_limits(self.filesystem_limits);
        if let Some(input_dir) = &self.input_dir {
            vfs = vfs.with_input(input_dir)?;
        }
        vfs = match self.output_dir {
            Some((path, dir_perms, file_perms)) => {
                vfs.with_output_dir(path, dir_perms, file_perms)?
            }
            None if self.temp_output => vfs.with_temp_output()?,
            None => vfs,
        };
        let fs = std::sync::Arc::new(std::sync::Mutex::new(vfs));
        let inner = self
            .guest
            .build(self.config, self.tools, network.clone(), fs.clone())?;
        Ok(Sandbox { inner, network, fs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_size_combines_heap_and_stack_budgets() {
        let config = SandboxConfig {
            heap_size: 25 * 1024 * 1024,
            stack_size: 35 * 1024 * 1024,
            ..Default::default()
        };
        assert_eq!(config.scratch_size().unwrap(), 60 * 1024 * 1024);
    }

    #[test]
    fn scratch_size_rounds_up_to_a_page_boundary() {
        let config = SandboxConfig {
            heap_size: 25 * 1024 * 1024 + 1,
            stack_size: 35 * 1024 * 1024,
            ..Default::default()
        };
        assert_eq!(
            config.scratch_size().unwrap(),
            60 * 1024 * 1024 + page_size::get().max(4096)
        );
    }

    #[test]
    fn scratch_size_rejects_overflow() {
        let config = SandboxConfig {
            heap_size: u64::MAX,
            stack_size: 1,
            ..Default::default()
        };
        assert!(config.scratch_size().is_err());
    }

    #[test]
    fn scratch_size_rejects_alignment_overflow() {
        let config = SandboxConfig {
            heap_size: u64::MAX,
            stack_size: 0,
            ..Default::default()
        };
        assert!(config.scratch_size().is_err());
    }

    #[test]
    fn interrupt_handle_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<InterruptHandle>();
    }

    struct TestGuest;

    struct TestGuestSandbox;

    impl Guest for TestGuest {
        type Sandbox = TestGuestSandbox;

        fn build(
            self,
            _config: SandboxConfig,
            _tools: ToolRegistry,
            _network: std::sync::Arc<std::sync::Mutex<NetworkPermissions>>,
            _fs: std::sync::Arc<std::sync::Mutex<CapFs>>,
        ) -> Result<Self::Sandbox> {
            Ok(TestGuestSandbox)
        }
    }

    impl GuestSandbox for TestGuestSandbox {
        type SnapshotData = ();

        fn run(&mut self, _code: &str) -> Result<ExecutionResult> {
            unreachable!("test backend does not execute guest code")
        }

        fn snapshot(&mut self) -> Result<Snapshot<Self::SnapshotData>> {
            Ok(Snapshot::new("test", std::sync::Arc::new(())))
        }

        fn restore(&mut self, _snapshot: &Snapshot<Self::SnapshotData>) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn restore_explicitly_clears_output_for_external_guest_backends() {
        let output = tempfile::tempdir().unwrap();
        let mut sandbox = SandboxBuilder::new()
            .output_dir(
                output.path(),
                DirPerms::READ | DirPerms::MUTATE,
                FilePerms::READ | FilePerms::WRITE,
            )
            .guest(TestGuest)
            .build()
            .unwrap();
        let snapshot = sandbox.snapshot().unwrap();
        std::fs::write(output.path().join("stale.txt"), b"stale").unwrap();

        sandbox.restore(&snapshot).unwrap();

        assert!(!output.path().join("stale.txt").exists());
    }
}
