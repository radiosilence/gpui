#![doc = include_str!("../README.md")]

mod cosmic_text_system;
mod wgpu_atlas;
mod wgpu_context;
mod wgpu_renderer;

pub use cosmic_text_system::*;
pub use wgpu;
pub use wgpu_atlas::*;
pub use wgpu_context::*;
#[cfg(all(not(target_family = "wasm"), any(test, feature = "headless-renderer")))]
pub use wgpu_renderer::WgpuHeadlessRenderer;
pub use wgpu_renderer::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};

/// Held by a test for as long as it uses the GPU, before anything it makes.
/// To name an object, as wgpu does in debug builds, the Vulkan loader walks its
/// list of devices with no lock, so a device that one test makes or drops can
/// crash another.
#[cfg(all(test, not(target_family = "wasm")))]
fn use_gpu_alone() -> parking_lot::MutexGuard<'static, ()> {
    static GPU: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    GPU.lock()
}
