use super::*;

/// Preserve vanilla's detached state even when a listener tries to clear it.
pub(in crate::game) fn camera_detached_result(vanilla: bool, detached: bool) -> bool {
    vanilla || detached
}

impl Game<'_> {
    /// Ask listeners how the world renderer should interpret the camera.
    pub(in crate::game) fn native_camera_detached(&self, vanilla: bool, detached: &mut bool) {
        self.fire_camera_detached(vanilla, detached);
    }
}

#[cfg(test)]
mod tests {
    use super::camera_detached_result;

    #[test]
    fn camera_detached_only_adds_body_visibility() {
        // No listener leaves first-person unchanged; an opt-in makes the body visible.
        assert!(!camera_detached_result(false, false));
        assert!(camera_detached_result(false, true));
        // A listener cannot hide the third-person body by clearing detached.
        assert!(camera_detached_result(true, false));
    }
}
