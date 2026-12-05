//! The locked screen (PIPE-12, PKS-05, PKS-07): a link that would show the
//! picker goes to the alternative browser, or waits for the unlock.

use super::{LinkRequest, Pipeline, Resolution, Step};
use crate::target::{Availability, Target};

impl Pipeline {
    /// PIPE-12 for a screen that locked after `request` resolved to the
    /// picker as `resolution`: the resolution that goes to the alternative
    /// browser instead, with `apps` saying whether it can open. `None` when
    /// the link keeps waiting for the picker: PKS-05 is off, the alternative
    /// is the picker too (PKS-07), or the link already resolved on a locked
    /// screen.
    #[must_use]
    pub fn resolve_late_lock(
        &self,
        resolution: &Resolution,
        request: &LinkRequest,
        apps: &dyn Availability,
    ) -> Option<Resolution> {
        if request.screen_locked || resolution.target != Target::Picker {
            return None;
        }
        let locked = LinkRequest {
            screen_locked: true,
            ..request.clone()
        };
        let mut resolution = resolution.clone();
        self.skip_picker_when_locked(&mut resolution, &locked, apps);
        (resolution.target != Target::Picker).then_some(resolution)
    }

    /// PIPE-12 and PKS-07: when `request` arrived on a locked screen and
    /// PKS-05 is on, send a `resolution` bound for the picker to the
    /// alternative browser, with `apps` saying whether it can open, or mark it
    /// held until the unlock when the alternative is the picker too.
    pub(super) fn skip_picker_when_locked(
        &self,
        resolution: &mut Resolution,
        request: &LinkRequest,
        apps: &dyn Availability,
    ) {
        if resolution.target != Target::Picker
            || !request.screen_locked
            || !self.config.picker.skip_when_locked
        {
            return;
        }
        let alternative = self.config.browsers.alternative.clone();
        resolution.steps.push(Step::LockedScreen {
            target: alternative.clone(),
        });
        let target = self.settle(&alternative, apps, &mut resolution.steps);
        if target == Target::Picker {
            resolution.steps.push(Step::HeldUntilUnlock);
            resolution.hold_until_unlock = true;
        }
        resolution.target = target;
    }
}
