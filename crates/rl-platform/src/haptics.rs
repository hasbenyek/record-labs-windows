//! Cross-platform haptic feedback abstraction.
//!
//! Currently a lightweight hook-based no-op on Windows desktop while providing
//! dedicated iOS (`UIImpactFeedbackGenerator` / `UISelectionFeedbackGenerator`)
//! and Android (`HapticFeedbackConstants` via JNI) integration entry points for
//! future mobile targets.

use std::sync::OnceLock;

/// Tactile feedback categories aligned with iOS / Android standard haptics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HapticEffect {
    /// Subtle tap for transport buttons and toolbar icon actions.
    LightTap,
    /// Medium tap for primary play/pause and prominent sheet actions.
    MediumTap,
    /// Fine detent feedback for tab switches and segmented toggles.
    Selection,
}

/// Optional host-registered haptic callback used on platforms or tests that
/// wire native vibration / Taptic Engine bridges at runtime.
pub trait HapticBackend: Send + Sync + 'static {
    fn trigger(&self, effect: HapticEffect);
}

static BACKEND: OnceLock<Box<dyn HapticBackend>> = OnceLock::new();

/// Registers a global platform haptic backend once at startup.
/// Subsequent calls are ignored and return `false`.
pub fn register_haptic_backend(backend: impl HapticBackend) -> bool {
    BACKEND.set(Box::new(backend)).is_ok()
}

/// Triggers platform-appropriate haptic feedback for interactive controls.
pub fn trigger_haptic(effect: HapticEffect) {
    if let Some(backend) = BACKEND.get() {
        backend.trigger(effect);
        return;
    }

    #[cfg(target_os = "ios")]
    {
        trigger_ios_haptic(effect);
    }

    #[cfg(target_os = "android")]
    {
        trigger_android_haptic(effect);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = effect;
    }
}

#[cfg(target_os = "ios")]
fn trigger_ios_haptic(_effect: HapticEffect) {
    // Future iOS port: bridge to UIImpactFeedbackGenerator(style: .light/.medium)
    // and UISelectionFeedbackGenerator().selectionChanged().
}

#[cfg(target_os = "android")]
fn trigger_android_haptic(_effect: HapticEffect) {
    crate::android_os::trigger_haptic();
}

#[cfg(test)]
mod tests {
    use super::{HapticEffect, trigger_haptic};

    #[test]
    fn trigger_haptic_is_safe_without_registered_backend() {
        trigger_haptic(HapticEffect::LightTap);
        trigger_haptic(HapticEffect::MediumTap);
        trigger_haptic(HapticEffect::Selection);
    }
}
