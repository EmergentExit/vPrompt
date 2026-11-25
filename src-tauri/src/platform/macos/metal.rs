//! GPU memory from Metal. Apple Silicon has unified memory, where
//! `recommendedMaxWorkingSetSize` is what the GPU may use ("VRAM" for tiering).

pub use crate::local::hardware::MetalInfo;

/// The default Metal device, or None without Metal (VMs, some Intel Macs).
pub fn metal_info() -> Option<MetalInfo> {
    use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice};
    let dev = MTLCreateSystemDefaultDevice()?;
    Some(MetalInfo {
        unified_memory: dev.hasUnifiedMemory(),
        recommended_max_working_set: dev.recommendedMaxWorkingSetSize(),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn metal_info_does_not_crash() {
        // None on machines without Metal; Some on real hardware.
        println!("{:?}", super::metal_info());
    }
}
