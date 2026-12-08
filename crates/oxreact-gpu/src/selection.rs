// SPDX-License-Identifier: MIT
//! Ordered GPU backend fallback, capability validation, and structured
//! startup failure diagnostics.

use std::collections::HashMap;
use std::fmt;

use crate::AdapterPreference;

/// Target operating system, parameterized so every platform's fallback order
/// can be unit-tested on any host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetPlatform {
    Linux,
    MacOs,
    Windows,
}

impl TargetPlatform {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
        }
    }
}

/// Graphics API backend candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BackendKind {
    Metal,
    Dx12,
    Vulkan,
    Gles,
}

impl BackendKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Metal => "Metal",
            Self::Dx12 => "Direct3D 12",
            Self::Vulkan => "Vulkan",
            Self::Gles => "OpenGL / GLES",
        }
    }

    pub const fn to_wgpu(self) -> wgpu::Backends {
        match self {
            Self::Metal => wgpu::Backends::METAL,
            Self::Dx12 => wgpu::Backends::DX12,
            Self::Vulkan => wgpu::Backends::VULKAN,
            Self::Gles => wgpu::Backends::GL,
        }
    }

    pub const fn from_wgpu(backend: wgpu::Backend) -> Option<Self> {
        match backend {
            wgpu::Backend::Metal => Some(Self::Metal),
            wgpu::Backend::Dx12 => Some(Self::Dx12),
            wgpu::Backend::Vulkan => Some(Self::Vulkan),
            wgpu::Backend::Gl => Some(Self::Gles),
            _ => None,
        }
    }

    pub const fn supported_on(self, platform: TargetPlatform) -> bool {
        matches!(
            (platform, self),
            (TargetPlatform::MacOs, Self::Metal)
                | (TargetPlatform::Windows, Self::Dx12 | Self::Vulkan)
                | (TargetPlatform::Linux, Self::Vulkan | Self::Gles)
        )
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Explicit backend override from `OXREACT_GPU_BACKEND` or `WGPU_BACKEND`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendOverride {
    #[default]
    Auto,
    Only(BackendKind),
    /// Reject every backend, forcing fallback exhaustion and the error dialog.
    None,
}

impl BackendOverride {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "vulkan" | "vk" => Ok(Self::Only(BackendKind::Vulkan)),
            "dx12" | "d3d12" => Ok(Self::Only(BackendKind::Dx12)),
            "metal" | "mtl" => Ok(Self::Only(BackendKind::Metal)),
            "gles" | "gl" | "opengl" => Ok(Self::Only(BackendKind::Gles)),
            "none" => Ok(Self::None),
            other => Err(format!(
                "invalid GPU backend override {other:?} (expected auto, vulkan, dx12, metal, gles, or none)"
            )),
        }
    }
}

/// Resolved adapter and backend selection preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuSelectionConfig {
    pub preference: AdapterPreference,
    pub backend: BackendOverride,
}

impl GpuSelectionConfig {
    pub const fn new(preference: AdapterPreference) -> Self {
        Self {
            preference,
            backend: BackendOverride::Auto,
        }
    }

    /// Resolve selection preferences from CLI + environment variables.
    ///
    /// Precedence:
    /// - Adapter: explicit CLI `cli_adapter` (when `Some`), else `OXREACT_GPU_ADAPTER`, else `Auto`.
    /// - Backend: `OXREACT_GPU_BACKEND`, else `WGPU_BACKEND`, else `Auto`.
    pub fn from_env(cli_adapter: Option<AdapterPreference>) -> Result<Self, String> {
        Self::from_lookup(cli_adapter, |key| std::env::var(key).ok())
    }

    pub fn from_lookup(
        cli_adapter: Option<AdapterPreference>,
        mut get_env: impl FnMut(&str) -> Option<String>,
    ) -> Result<Self, String> {
        let preference = match cli_adapter {
            Some(pref) => pref,
            None => match get_env("OXREACT_GPU_ADAPTER") {
                Some(raw) if !raw.trim().is_empty() => raw
                    .trim()
                    .to_ascii_lowercase()
                    .parse::<AdapterPreference>()
                    .map_err(|err| format!("invalid OXREACT_GPU_ADAPTER {raw:?}: {err}"))?,
                _ => AdapterPreference::Auto,
            },
        };
        let backend_env = get_env("OXREACT_GPU_BACKEND")
            .filter(|v| !v.trim().is_empty())
            .or_else(|| get_env("WGPU_BACKEND").filter(|v| !v.trim().is_empty()));
        let backend = match backend_env {
            Some(raw) => BackendOverride::parse(&raw)?,
            None => BackendOverride::Auto,
        };
        Ok(Self {
            preference,
            backend,
        })
    }
}

/// Whether a candidate slot accepts hardware adapters, software adapters, or any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterTier {
    Any,
    Hardware,
    Software,
}

impl AdapterTier {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Hardware => "hardware",
            Self::Software => "software",
        }
    }

    /// Priority rank for a device type in this tier, or `None` if excluded.
    pub const fn rank(self, device_type: wgpu::DeviceType) -> Option<u8> {
        use wgpu::DeviceType as D;
        match (self, device_type) {
            (Self::Hardware, D::DiscreteGpu) => Some(0),
            (Self::Hardware, D::IntegratedGpu) => Some(1),
            (Self::Hardware, D::VirtualGpu) => Some(2),
            // wgpu's GLES backend reports unknown discrete GPUs as `Other`.
            (Self::Hardware, D::Other) => Some(3),
            (Self::Hardware, D::Cpu) => None,

            (Self::Software, D::Cpu) => Some(0),
            (Self::Software, _) => None,

            (Self::Any, D::DiscreteGpu) => Some(0),
            (Self::Any, D::IntegratedGpu) => Some(1),
            (Self::Any, D::VirtualGpu) => Some(2),
            (Self::Any, D::Other) => Some(3),
            (Self::Any, D::Cpu) => Some(4),
        }
    }
}

/// One ordered fallback step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CandidateSpec {
    pub backend: BackendKind,
    pub tier: AdapterTier,
}

/// Build the ordered list of `(backend, tier)` candidates for `platform` and `config`.
pub fn candidate_plan(platform: TargetPlatform, config: GpuSelectionConfig) -> Vec<CandidateSpec> {
    let default_plan: Vec<CandidateSpec> = match platform {
        TargetPlatform::Windows => vec![
            CandidateSpec {
                backend: BackendKind::Dx12,
                tier: AdapterTier::Hardware,
            },
            CandidateSpec {
                backend: BackendKind::Vulkan,
                tier: AdapterTier::Hardware,
            },
            CandidateSpec {
                backend: BackendKind::Dx12,
                tier: AdapterTier::Software,
            },
        ],
        TargetPlatform::Linux => vec![
            CandidateSpec {
                backend: BackendKind::Vulkan,
                tier: AdapterTier::Hardware,
            },
            CandidateSpec {
                backend: BackendKind::Gles,
                tier: AdapterTier::Hardware,
            },
            CandidateSpec {
                backend: BackendKind::Vulkan,
                tier: AdapterTier::Software,
            },
        ],
        TargetPlatform::MacOs => vec![CandidateSpec {
            backend: BackendKind::Metal,
            tier: AdapterTier::Any,
        }],
    };

    match config.backend {
        BackendOverride::None => Vec::new(),
        BackendOverride::Auto => default_plan
            .into_iter()
            .filter(|spec| match config.preference {
                AdapterPreference::Auto => true,
                AdapterPreference::Hardware => spec.tier != AdapterTier::Software,
                AdapterPreference::Software => spec.tier == AdapterTier::Software,
            })
            .collect(),
        BackendOverride::Only(backend) => {
            if !backend.supported_on(platform) {
                return Vec::new();
            }
            match config.preference {
                AdapterPreference::Auto => {
                    if platform == TargetPlatform::MacOs {
                        vec![CandidateSpec {
                            backend,
                            tier: AdapterTier::Any,
                        }]
                    } else {
                        vec![
                            CandidateSpec {
                                backend,
                                tier: AdapterTier::Hardware,
                            },
                            CandidateSpec {
                                backend,
                                tier: AdapterTier::Software,
                            },
                        ]
                    }
                }
                AdapterPreference::Hardware => vec![CandidateSpec {
                    backend,
                    tier: AdapterTier::Hardware,
                }],
                AdapterPreference::Software => vec![CandidateSpec {
                    backend,
                    tier: AdapterTier::Software,
                }],
            }
        }
    }
}

/// Minimum limits and downlevel flags required by `oxreact-gpu` and Vello 0.12.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterCapabilities {
    pub downlevel_flags: wgpu::DownlevelFlags,
    pub max_storage_buffers_per_shader_stage: u32,
    pub max_storage_textures_per_shader_stage: u32,
    pub max_compute_workgroup_storage_size: u32,
    pub max_compute_invocations_per_workgroup: u32,
    pub max_texture_dimension_2d: u32,
}

impl AdapterCapabilities {
    pub const MIN_STORAGE_BUFFERS: u32 = 8;
    pub const MIN_STORAGE_TEXTURES: u32 = 1;
    pub const MIN_COMPUTE_WORKGROUP_STORAGE_BYTES: u32 = 16_384;
    pub const MIN_COMPUTE_INVOCATIONS_PER_WORKGROUP: u32 = 256;
    pub const MIN_TEXTURE_DIMENSION_2D: u32 = 4_096;

    pub fn from_adapter(adapter: &wgpu::Adapter) -> Self {
        let limits = adapter.limits();
        let downlevel = adapter.get_downlevel_capabilities();
        Self {
            downlevel_flags: downlevel.flags,
            max_storage_buffers_per_shader_stage: limits.max_storage_buffers_per_shader_stage,
            max_storage_textures_per_shader_stage: limits.max_storage_textures_per_shader_stage,
            max_compute_workgroup_storage_size: limits.max_compute_workgroup_storage_size,
            max_compute_invocations_per_workgroup: limits.max_compute_invocations_per_workgroup,
            max_texture_dimension_2d: limits.max_texture_dimension_2d,
        }
    }

    /// Capabilities meeting every requirement of Oxreact and Vello 0.12.
    pub fn full_for_tests() -> Self {
        Self {
            downlevel_flags: wgpu::DownlevelFlags::COMPUTE_SHADERS
                | wgpu::DownlevelFlags::INDIRECT_EXECUTION
                | wgpu::DownlevelFlags::VERTEX_STORAGE
                | wgpu::DownlevelFlags::VIEW_FORMATS,
            max_storage_buffers_per_shader_stage: 16,
            max_storage_textures_per_shader_stage: 8,
            max_compute_workgroup_storage_size: 32_768,
            max_compute_invocations_per_workgroup: 1024,
            max_texture_dimension_2d: 16_384,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut missing = Vec::new();
        if !self
            .downlevel_flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
        {
            missing.push("compute shaders".to_owned());
        }
        if !self
            .downlevel_flags
            .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION)
        {
            missing.push("indirect compute dispatch".to_owned());
        }
        if !self
            .downlevel_flags
            .contains(wgpu::DownlevelFlags::VERTEX_STORAGE)
        {
            missing.push("vertex shader storage buffers".to_owned());
        }
        if self.max_storage_buffers_per_shader_stage < Self::MIN_STORAGE_BUFFERS {
            missing.push(format!(
                "storage buffers per stage ({} < {})",
                self.max_storage_buffers_per_shader_stage,
                Self::MIN_STORAGE_BUFFERS
            ));
        }
        if self.max_storage_textures_per_shader_stage < Self::MIN_STORAGE_TEXTURES {
            missing.push(format!(
                "storage textures per stage ({} < {})",
                self.max_storage_textures_per_shader_stage,
                Self::MIN_STORAGE_TEXTURES
            ));
        }
        if self.max_compute_workgroup_storage_size < Self::MIN_COMPUTE_WORKGROUP_STORAGE_BYTES {
            missing.push(format!(
                "compute workgroup storage ({} < {} bytes)",
                self.max_compute_workgroup_storage_size,
                Self::MIN_COMPUTE_WORKGROUP_STORAGE_BYTES
            ));
        }
        if self.max_compute_invocations_per_workgroup < Self::MIN_COMPUTE_INVOCATIONS_PER_WORKGROUP
        {
            missing.push(format!(
                "compute invocations per workgroup ({} < {})",
                self.max_compute_invocations_per_workgroup,
                Self::MIN_COMPUTE_INVOCATIONS_PER_WORKGROUP
            ));
        }
        if self.max_texture_dimension_2d < Self::MIN_TEXTURE_DIMENSION_2D {
            missing.push(format!(
                "max 2D texture size ({} < {})",
                self.max_texture_dimension_2d,
                Self::MIN_TEXTURE_DIMENSION_2D
            ));
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "missing required GPU capabilities: {}",
                missing.join(", ")
            ))
        }
    }
}

/// Stage at which a backend/adapter candidate failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureStage {
    Config,
    Instance,
    Surface,
    Adapter,
    Capability,
    Device,
    Pipeline,
    SurfaceConfig,
    FirstFrame,
}

impl FailureStage {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Config => "configuration",
            Self::Instance => "instance initialization",
            Self::Surface => "window surface creation",
            Self::Adapter => "adapter enumeration",
            Self::Capability => "capability check",
            Self::Device => "device creation",
            Self::Pipeline => "shader/pipeline validation",
            Self::SurfaceConfig => "surface configuration",
            Self::FirstFrame => "first frame render/present",
        }
    }
}

impl fmt::Display for FailureStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Record of one failed backend or adapter attempt during startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendAttempt {
    pub backend: Option<BackendKind>,
    pub tier: Option<AdapterTier>,
    pub adapter_name: Option<String>,
    pub device_type: Option<wgpu::DeviceType>,
    pub driver: Option<String>,
    pub stage: FailureStage,
    pub reason: String,
}

impl fmt::Display for BackendAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let backend = self.backend.map_or("Graphics", BackendKind::name);
        write!(f, "{backend}")?;
        if let Some(tier) = self.tier {
            write!(f, " ({})", tier.name())?;
        }
        if let Some(name) = &self.adapter_name {
            write!(f, " [{name}")?;
            if let Some(dt) = self.device_type {
                write!(f, ", {dt:?}")?;
            }
            write!(f, "]")?;
        }
        write!(f, " failed at {}: {}", self.stage, self.reason)
    }
}

/// Structured error returned when no compatible graphics backend could start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphicsError {
    pub platform: TargetPlatform,
    pub config: GpuSelectionConfig,
    pub attempts: Vec<BackendAttempt>,
}

impl GraphicsError {
    pub fn actionable_advice(&self) -> &'static str {
        match self.platform {
            TargetPlatform::Linux => {
                "Install or update your GPU Vulkan drivers (for example, mesa-vulkan-drivers \
                 or your vendor Vulkan ICD), or install Mesa's software Vulkan driver \
                 (lavapipe / vulkan-swrast) for CPU rendering."
            }
            TargetPlatform::Windows => {
                "Update your graphics drivers (Intel, AMD, or NVIDIA) to a version supporting \
                 Direct3D 12 or Vulkan, or verify that Windows Direct3D 12 / WARP components \
                 are available."
            }
            TargetPlatform::MacOs => {
                "Verify that this Mac is running macOS 12 or later in an active desktop session \
                 with Metal graphics support."
            }
        }
    }

    /// Short user-facing summary of every failed backend attempt.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        out.push_str("No compatible graphics adapter could be initialized.\n\n");
        out.push_str(self.actionable_advice());
        if !self.attempts.is_empty() {
            out.push_str("\n\nAttempts:\n");
            for attempt in &self.attempts {
                out.push_str("• ");
                out.push_str(&attempt.to_string());
                out.push('\n');
            }
        }
        out
    }

    /// Full copyable diagnostic report for bug reports.
    pub fn diagnostic_report(&self, app_name: &str) -> String {
        let mut out = String::new();
        out.push_str(&format!("Application: {app_name}\n"));
        out.push_str(&format!(
            "Platform: {} ({}, {})\n",
            self.platform.name(),
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        out.push_str(&format!(
            "Selection: adapter={:?}, backend={:?}\n",
            self.config.preference, self.config.backend
        ));
        out.push_str("Attempts:\n");
        for (idx, attempt) in self.attempts.iter().enumerate() {
            out.push_str(&format!("  {}. {attempt}", idx + 1));
            if let Some(driver) = &attempt.driver
                && !driver.is_empty()
            {
                out.push_str(&format!(" (driver: {driver})"));
            }
            out.push('\n');
        }
        out
    }
}

impl fmt::Display for GraphicsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary())
    }
}

impl std::error::Error for GraphicsError {}

/// Metadata describing an enumerated adapter, independent of live wgpu objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterSummary {
    pub name: String,
    pub backend: BackendKind,
    pub device_type: wgpu::DeviceType,
    pub driver: String,
    pub driver_info: String,
    pub surface_supported: bool,
    pub capabilities: AdapterCapabilities,
}

impl AdapterSummary {
    pub fn from_adapter(adapter: &wgpu::Adapter, surface: Option<&wgpu::Surface<'_>>) -> Self {
        let info = adapter.get_info();
        Self {
            name: info.name,
            backend: BackendKind::from_wgpu(info.backend).unwrap_or(BackendKind::Vulkan),
            device_type: info.device_type,
            driver: info.driver,
            driver_info: info.driver_info,
            surface_supported: surface.is_none_or(|s| adapter.is_surface_supported(s)),
            capabilities: AdapterCapabilities::from_adapter(adapter),
        }
    }

    pub fn driver_label(&self) -> String {
        match (self.driver.is_empty(), self.driver_info.is_empty()) {
            (true, true) => String::new(),
            (false, true) => self.driver.clone(),
            (true, false) => self.driver_info.clone(),
            (false, false) => format!("{} ({})", self.driver, self.driver_info),
        }
    }
}

/// Abstract adapter enumeration and activation source so fallback selection is
/// exhaustively unit-testable without a real GPU.
/// Error returned from an adapter enumeration or activation stage.
pub type StageError = (FailureStage, String);

/// Adapters returned for one backend during enumeration.
pub type EnumeratedAdapters<H> = Vec<(AdapterSummary, H)>;

/// Abstract adapter enumeration and activation source so fallback selection is
/// exhaustively unit-testable without a real GPU.
pub trait AdapterSource {
    type Handle;
    type Activated;

    fn enumerate(
        &mut self,
        backend: BackendKind,
    ) -> Result<EnumeratedAdapters<Self::Handle>, StageError>;

    /// Activate an adapter (create device, validate pipeline, configure surface).
    /// `is_fallback` is true for any candidate after the platform's primary slot.
    fn activate(
        &mut self,
        summary: &AdapterSummary,
        handle: Self::Handle,
        is_fallback: bool,
    ) -> Result<Self::Activated, StageError>;
}

/// Outcome of a successful backend/adapter selection.
#[derive(Debug)]
pub struct SelectedAdapter<T> {
    pub summary: AdapterSummary,
    pub activated: T,
    /// True when the selected adapter is not the first candidate in the plan
    /// or is a CPU software adapter chosen under `Auto`.
    pub fallback_used: bool,
    /// Failures encountered on earlier candidates before this one succeeded.
    pub prior_attempts: Vec<BackendAttempt>,
}

/// Execute the ordered fallback selection against `source`.
pub fn select_with_source<S: AdapterSource>(
    platform: TargetPlatform,
    config: GpuSelectionConfig,
    require_surface: bool,
    source: &mut S,
) -> Result<SelectedAdapter<S::Activated>, GraphicsError> {
    let plan = candidate_plan(platform, config);
    let mut attempts = Vec::new();

    if plan.is_empty() {
        let reason = match config.backend {
            BackendOverride::None => {
                "all graphics backends disabled (OXREACT_GPU_BACKEND=none)".into()
            }
            BackendOverride::Only(b) if !b.supported_on(platform) => {
                format!("{} is not supported on {}", b.name(), platform.name())
            }
            _ => format!(
                "no {:?} graphics candidates available on {}",
                config.preference,
                platform.name()
            ),
        };
        attempts.push(BackendAttempt {
            backend: match config.backend {
                BackendOverride::Only(b) => Some(b),
                _ => None,
            },
            tier: None,
            adapter_name: None,
            device_type: None,
            driver: None,
            stage: FailureStage::Config,
            reason,
        });
        return Err(GraphicsError {
            platform,
            config,
            attempts,
        });
    }

    // Cache enumerated adapters per backend so trying Vulkan HW then Vulkan SW
    // only enumerates Vulkan once.
    let mut cached: HashMap<BackendKind, Result<EnumeratedAdapters<S::Handle>, StageError>> =
        HashMap::new();
    let mut failed_attempts = Vec::new();

    for (slot_index, spec) in plan.iter().enumerate() {
        let is_fallback = slot_index > 0 || spec.tier == AdapterTier::Software;
        let entry = cached
            .entry(spec.backend)
            .or_insert_with(|| source.enumerate(spec.backend));

        let adapters = match entry {
            Ok(list) => list,
            Err((stage, reason)) => {
                // Record the backend-level enumeration error once per slot.
                let attempt = BackendAttempt {
                    backend: Some(spec.backend),
                    tier: Some(spec.tier),
                    adapter_name: None,
                    device_type: None,
                    driver: None,
                    stage: *stage,
                    reason: reason.clone(),
                };
                attempts.push(attempt.clone());
                failed_attempts.push(attempt);
                continue;
            }
        };

        // Take matching adapters out of the cache for this tier in priority order
        // so later tiers (e.g. Vulkan SW after Vulkan HW) still see the rest.
        let mut matching_indices: Vec<(u8, usize)> = adapters
            .iter()
            .enumerate()
            .filter_map(|(idx, (summary, _))| {
                spec.tier.rank(summary.device_type).map(|rank| (rank, idx))
            })
            .collect();

        if matching_indices.is_empty() {
            // An absent tier (e.g. no hardware GPU on a software-only host) is
            // recorded for total-exhaustion diagnostics, not as a failed candidate.
            attempts.push(BackendAttempt {
                backend: Some(spec.backend),
                tier: Some(spec.tier),
                adapter_name: None,
                device_type: None,
                driver: None,
                stage: FailureStage::Adapter,
                reason: format!("no {} adapter found", spec.tier.name()),
            });
            continue;
        }

        // Remove in descending index order, then sort by priority rank ascending.
        matching_indices.sort_by_key(|&(_, idx)| std::cmp::Reverse(idx));
        let mut tier_adapters: Vec<(u8, AdapterSummary, S::Handle)> = matching_indices
            .into_iter()
            .map(|(rank, idx)| {
                let (summary, handle) = adapters.remove(idx);
                (rank, summary, handle)
            })
            .collect();
        tier_adapters.sort_by_key(|(rank, _, _)| *rank);

        for (_, summary, handle) in tier_adapters {
            let driver = summary.driver_label();
            if require_surface && !summary.surface_supported {
                let attempt = BackendAttempt {
                    backend: Some(spec.backend),
                    tier: Some(spec.tier),
                    adapter_name: Some(summary.name),
                    device_type: Some(summary.device_type),
                    driver: (!driver.is_empty()).then_some(driver),
                    stage: FailureStage::Surface,
                    reason: "adapter cannot present to the window surface".into(),
                };
                attempts.push(attempt.clone());
                failed_attempts.push(attempt);
                continue;
            }
            if let Err(reason) = summary.capabilities.validate() {
                let attempt = BackendAttempt {
                    backend: Some(spec.backend),
                    tier: Some(spec.tier),
                    adapter_name: Some(summary.name),
                    device_type: Some(summary.device_type),
                    driver: (!driver.is_empty()).then_some(driver),
                    stage: FailureStage::Capability,
                    reason,
                };
                attempts.push(attempt.clone());
                failed_attempts.push(attempt);
                continue;
            }
            match source.activate(&summary, handle, is_fallback) {
                Ok(activated) => {
                    return Ok(SelectedAdapter {
                        fallback_used: !failed_attempts.is_empty(),
                        summary,
                        activated,
                        prior_attempts: failed_attempts,
                    });
                }
                Err((stage, reason)) => {
                    let attempt = BackendAttempt {
                        backend: Some(spec.backend),
                        tier: Some(spec.tier),
                        adapter_name: Some(summary.name),
                        device_type: Some(summary.device_type),
                        driver: (!driver.is_empty()).then_some(driver),
                        stage,
                        reason,
                    };
                    attempts.push(attempt.clone());
                    failed_attempts.push(attempt);
                }
            }
        }
    }

    Err(GraphicsError {
        platform,
        config,
        attempts,
    })
}

/// Whether verbose GPU adapter selection logging is enabled.
pub fn gpu_logging_enabled() -> bool {
    std::env::var_os("OXREACT_GPU_LOG").is_some()
        || std::env::var_os("OXREACT_STARTUP_PROFILE").is_some()
}

/// Format stderr log lines for adapter selection.
///
/// Logs unconditionally only when at least one candidate actually failed
/// (`prior_attempts` non-empty): one line per failed candidate plus the final
/// chosen adapter. Selecting a software adapter because it is the only adapter
/// present stays silent unless `verbose` (`OXREACT_GPU_LOG` or
/// `OXREACT_STARTUP_PROFILE`) is set.
pub fn format_selection_log<T>(selected: &SelectedAdapter<T>, verbose: bool) -> Vec<String> {
    if selected.prior_attempts.is_empty() && !verbose {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(selected.prior_attempts.len() + 1);
    for attempt in &selected.prior_attempts {
        lines.push(format!(
            "oxreact-gpu: fallback past failed candidate: {attempt}"
        ));
    }
    let driver = selected.summary.driver_label();
    let driver_suffix = if driver.is_empty() {
        String::new()
    } else {
        format!(" [{driver}]")
    };
    if !selected.prior_attempts.is_empty() {
        lines.push(format!(
            "oxreact-gpu: using fallback {} adapter {:?} ({:?}){driver_suffix}",
            selected.summary.backend, selected.summary.name, selected.summary.device_type
        ));
    } else {
        lines.push(format!(
            "oxreact-gpu: selected {} adapter {:?} ({:?}){driver_suffix}",
            selected.summary.backend, selected.summary.name, selected.summary.device_type
        ));
    }
    lines
}

/// Emit adapter selection and fallback diagnostics to stderr.
pub fn log_selection<T>(selected: &SelectedAdapter<T>) {
    for line in format_selection_log(selected, gpu_logging_enabled()) {
        eprintln!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeAdapter {
        summary: AdapterSummary,
        activate: Result<&'static str, (FailureStage, &'static str)>,
    }

    struct FakeSource {
        backends: HashMap<BackendKind, Result<Vec<FakeAdapter>, (FailureStage, &'static str)>>,
        activated_flags: Vec<(String, bool)>,
    }

    impl FakeSource {
        fn new() -> Self {
            Self {
                backends: HashMap::new(),
                activated_flags: Vec::new(),
            }
        }

        fn with_backend(mut self, backend: BackendKind, adapters: Vec<FakeAdapter>) -> Self {
            self.backends.insert(backend, Ok(adapters));
            self
        }

        fn with_backend_error(
            mut self,
            backend: BackendKind,
            stage: FailureStage,
            reason: &'static str,
        ) -> Self {
            self.backends.insert(backend, Err((stage, reason)));
            self
        }
    }

    impl AdapterSource for FakeSource {
        type Handle = Result<&'static str, (FailureStage, &'static str)>;
        type Activated = &'static str;

        fn enumerate(
            &mut self,
            backend: BackendKind,
        ) -> Result<Vec<(AdapterSummary, Self::Handle)>, (FailureStage, String)> {
            match self.backends.remove(&backend) {
                Some(Ok(list)) => Ok(list.into_iter().map(|a| (a.summary, a.activate)).collect()),
                Some(Err((stage, reason))) => Err((stage, reason.to_owned())),
                None => Ok(Vec::new()),
            }
        }

        fn activate(
            &mut self,
            summary: &AdapterSummary,
            handle: Self::Handle,
            is_fallback: bool,
        ) -> Result<Self::Activated, (FailureStage, String)> {
            self.activated_flags
                .push((summary.name.clone(), is_fallback));
            handle.map_err(|(stage, reason)| (stage, reason.to_owned()))
        }
    }

    fn fake(
        backend: BackendKind,
        name: &str,
        device_type: wgpu::DeviceType,
        activate: Result<&'static str, (FailureStage, &'static str)>,
    ) -> FakeAdapter {
        FakeAdapter {
            summary: AdapterSummary {
                name: name.to_owned(),
                backend,
                device_type,
                driver: "test-driver".to_owned(),
                driver_info: "1.0".to_owned(),
                surface_supported: true,
                capabilities: AdapterCapabilities::full_for_tests(),
            },
            activate,
        }
    }

    #[test]
    fn platform_fallback_plans_match_design_order() {
        let win = candidate_plan(TargetPlatform::Windows, GpuSelectionConfig::default());
        assert_eq!(
            win,
            vec![
                CandidateSpec {
                    backend: BackendKind::Dx12,
                    tier: AdapterTier::Hardware,
                },
                CandidateSpec {
                    backend: BackendKind::Vulkan,
                    tier: AdapterTier::Hardware,
                },
                CandidateSpec {
                    backend: BackendKind::Dx12,
                    tier: AdapterTier::Software,
                },
            ]
        );

        let linux = candidate_plan(TargetPlatform::Linux, GpuSelectionConfig::default());
        assert_eq!(
            linux,
            vec![
                CandidateSpec {
                    backend: BackendKind::Vulkan,
                    tier: AdapterTier::Hardware,
                },
                CandidateSpec {
                    backend: BackendKind::Gles,
                    tier: AdapterTier::Hardware,
                },
                CandidateSpec {
                    backend: BackendKind::Vulkan,
                    tier: AdapterTier::Software,
                },
            ]
        );

        let mac = candidate_plan(TargetPlatform::MacOs, GpuSelectionConfig::default());
        assert_eq!(
            mac,
            vec![CandidateSpec {
                backend: BackendKind::Metal,
                tier: AdapterTier::Any,
            }]
        );
    }

    #[test]
    fn windows_falls_through_dx12_device_failure_to_vulkan_then_warp() {
        let mut source = FakeSource::new()
            .with_backend(
                BackendKind::Dx12,
                vec![
                    fake(
                        BackendKind::Dx12,
                        "Broken DX12 GPU",
                        wgpu::DeviceType::DiscreteGpu,
                        Err((FailureStage::Device, "DXGI_ERROR_DEVICE_REMOVED")),
                    ),
                    fake(
                        BackendKind::Dx12,
                        "Microsoft Basic Render Driver",
                        wgpu::DeviceType::Cpu,
                        Ok("warp"),
                    ),
                ],
            )
            .with_backend(
                BackendKind::Vulkan,
                vec![fake(
                    BackendKind::Vulkan,
                    "Broken Vulkan GPU",
                    wgpu::DeviceType::DiscreteGpu,
                    Err((FailureStage::Pipeline, "Vello shader compilation failed")),
                )],
            );

        let selected = select_with_source(
            TargetPlatform::Windows,
            GpuSelectionConfig::default(),
            true,
            &mut source,
        )
        .unwrap();

        assert_eq!(selected.activated, "warp");
        assert!(selected.fallback_used);
        assert_eq!(selected.prior_attempts.len(), 2);
        assert_eq!(selected.prior_attempts[0].stage, FailureStage::Device);
        assert_eq!(selected.prior_attempts[1].stage, FailureStage::Pipeline);
        // Primary DX12 was not marked fallback; Vulkan and WARP were.
        assert_eq!(
            source.activated_flags,
            vec![
                ("Broken DX12 GPU".to_owned(), false),
                ("Broken Vulkan GPU".to_owned(), true),
                ("Microsoft Basic Render Driver".to_owned(), true),
            ]
        );
    }

    #[test]
    fn linux_skips_incapable_gles_and_falls_back_to_lavapipe() {
        let mut old_gl = fake(
            BackendKind::Gles,
            "Old OpenGL 3.3 GPU",
            wgpu::DeviceType::Other,
            Ok("old-gl"),
        );
        old_gl.summary.capabilities.downlevel_flags = wgpu::DownlevelFlags::empty();
        old_gl
            .summary
            .capabilities
            .max_storage_buffers_per_shader_stage = 0;

        let mut source = FakeSource::new()
            .with_backend(
                BackendKind::Vulkan,
                vec![fake(
                    BackendKind::Vulkan,
                    "llvmpipe (LLVM 20)",
                    wgpu::DeviceType::Cpu,
                    Ok("lavapipe"),
                )],
            )
            .with_backend(BackendKind::Gles, vec![old_gl]);

        let selected = select_with_source(
            TargetPlatform::Linux,
            GpuSelectionConfig::default(),
            true,
            &mut source,
        )
        .unwrap();

        assert_eq!(selected.activated, "lavapipe");
        assert!(selected.fallback_used);
        assert_eq!(selected.prior_attempts.len(), 1);
        assert_eq!(selected.prior_attempts[0].stage, FailureStage::Capability);
        assert!(
            selected.prior_attempts[0]
                .reason
                .contains("compute shaders")
        );
        let log_lines = format_selection_log(&selected, false);
        assert_eq!(log_lines.len(), 2);
        assert!(log_lines[0].contains("Old OpenGL 3.3 GPU"));
        assert!(log_lines[1].contains("using fallback Vulkan adapter"));
    }

    #[test]
    fn software_only_host_is_silent_without_verbose_log_and_logs_when_verbose() {
        let mut source = FakeSource::new().with_backend(
            BackendKind::Vulkan,
            vec![fake(
                BackendKind::Vulkan,
                "llvmpipe (LLVM 20)",
                wgpu::DeviceType::Cpu,
                Ok("lavapipe"),
            )],
        );

        let selected = select_with_source(
            TargetPlatform::Linux,
            GpuSelectionConfig::default(),
            false,
            &mut source,
        )
        .unwrap();

        assert_eq!(selected.activated, "lavapipe");
        assert!(!selected.fallback_used);
        assert!(selected.prior_attempts.is_empty());
        assert!(
            format_selection_log(&selected, false).is_empty(),
            "selecting the only available software adapter must stay silent on stderr"
        );
        let verbose = format_selection_log(&selected, true);
        assert_eq!(verbose.len(), 1);
        assert!(verbose[0].contains("selected Vulkan adapter \"llvmpipe (LLVM 20)\""));
    }

    #[test]
    fn fallback_after_real_candidate_failure_logs_failure_and_final_choice() {
        let mut source = FakeSource::new().with_backend(
            BackendKind::Vulkan,
            vec![
                fake(
                    BackendKind::Vulkan,
                    "Broken Discrete GPU",
                    wgpu::DeviceType::DiscreteGpu,
                    Err((FailureStage::Device, "VK_ERROR_DEVICE_LOST")),
                ),
                fake(
                    BackendKind::Vulkan,
                    "llvmpipe (LLVM 20)",
                    wgpu::DeviceType::Cpu,
                    Ok("lavapipe"),
                ),
            ],
        );

        let selected = select_with_source(
            TargetPlatform::Linux,
            GpuSelectionConfig::default(),
            false,
            &mut source,
        )
        .unwrap();

        assert_eq!(selected.activated, "lavapipe");
        assert!(selected.fallback_used);
        assert_eq!(selected.prior_attempts.len(), 1);
        let lines = format_selection_log(&selected, false);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("Broken Discrete GPU"));
        assert!(lines[0].contains("VK_ERROR_DEVICE_LOST"));
        assert!(lines[1].contains("using fallback Vulkan adapter \"llvmpipe (LLVM 20)\""));
    }

    #[test]
    fn linux_falls_back_to_capable_gles_hardware_before_lavapipe() {
        let mut source = FakeSource::new()
            .with_backend_error(
                BackendKind::Vulkan,
                FailureStage::Instance,
                "libvulkan.so.1 missing",
            )
            .with_backend(
                BackendKind::Gles,
                vec![fake(
                    BackendKind::Gles,
                    "Mesa Iris OpenGL 4.6",
                    wgpu::DeviceType::IntegratedGpu,
                    Ok("mesa-gl"),
                )],
            );

        let selected = select_with_source(
            TargetPlatform::Linux,
            GpuSelectionConfig::default(),
            true,
            &mut source,
        )
        .unwrap();

        assert_eq!(selected.activated, "mesa-gl");
        assert!(selected.fallback_used);
        assert_eq!(selected.prior_attempts.len(), 1);
        assert_eq!(selected.prior_attempts[0].stage, FailureStage::Instance);
    }

    #[test]
    fn hardware_preference_never_falls_back_to_software() {
        let mut source = FakeSource::new().with_backend(
            BackendKind::Vulkan,
            vec![fake(
                BackendKind::Vulkan,
                "llvmpipe",
                wgpu::DeviceType::Cpu,
                Ok("lavapipe"),
            )],
        );

        let error = select_with_source(
            TargetPlatform::Linux,
            GpuSelectionConfig::new(AdapterPreference::Hardware),
            false,
            &mut source,
        )
        .unwrap_err();

        assert_eq!(error.attempts.len(), 2);
        assert!(error.summary().contains("No compatible graphics adapter"));
        assert!(error.actionable_advice().contains("Vulkan"));
    }

    #[test]
    fn backend_none_forces_exhaustion_with_diagnostic_report() {
        let mut source = FakeSource::new().with_backend(
            BackendKind::Vulkan,
            vec![fake(
                BackendKind::Vulkan,
                "RTX 5070",
                wgpu::DeviceType::DiscreteGpu,
                Ok("rtx"),
            )],
        );

        let error = select_with_source(
            TargetPlatform::Linux,
            GpuSelectionConfig {
                preference: AdapterPreference::Auto,
                backend: BackendOverride::None,
            },
            true,
            &mut source,
        )
        .unwrap_err();

        assert_eq!(error.attempts.len(), 1);
        assert_eq!(error.attempts[0].stage, FailureStage::Config);
        let report = error.diagnostic_report("TestApp");
        assert!(report.contains("Application: TestApp"));
        assert!(report.contains("OXREACT_GPU_BACKEND=none"));
    }

    #[test]
    fn macos_fails_directly_to_error_without_software_fallback() {
        let mut source = FakeSource::new().with_backend(
            BackendKind::Metal,
            vec![fake(
                BackendKind::Metal,
                "Apple M4",
                wgpu::DeviceType::IntegratedGpu,
                Err((FailureStage::FirstFrame, "no drawable in locked session")),
            )],
        );

        let error = select_with_source(
            TargetPlatform::MacOs,
            GpuSelectionConfig::default(),
            true,
            &mut source,
        )
        .unwrap_err();

        assert_eq!(error.attempts.len(), 1);
        assert_eq!(error.attempts[0].stage, FailureStage::FirstFrame);
        assert!(error.actionable_advice().contains("Metal"));
    }

    #[test]
    fn env_lookup_prefers_cli_and_oxreact_backend_over_wgpu_backend() {
        let env = |pairs: &[(&str, &str)]| {
            let map: HashMap<String, String> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            move |key: &str| map.get(key).cloned()
        };

        let cfg = GpuSelectionConfig::from_lookup(
            None,
            env(&[
                ("OXREACT_GPU_ADAPTER", "software"),
                ("WGPU_BACKEND", "vulkan"),
            ]),
        )
        .unwrap();
        assert_eq!(cfg.preference, AdapterPreference::Software);
        assert_eq!(cfg.backend, BackendOverride::Only(BackendKind::Vulkan));

        let cfg = GpuSelectionConfig::from_lookup(
            Some(AdapterPreference::Hardware),
            env(&[
                ("OXREACT_GPU_ADAPTER", "software"),
                ("OXREACT_GPU_BACKEND", "gles"),
                ("WGPU_BACKEND", "vulkan"),
            ]),
        )
        .unwrap();
        assert_eq!(cfg.preference, AdapterPreference::Hardware);
        assert_eq!(cfg.backend, BackendOverride::Only(BackendKind::Gles));

        assert!(
            GpuSelectionConfig::from_lookup(None, env(&[("OXREACT_GPU_BACKEND", "bogus")]))
                .is_err()
        );
    }
}
