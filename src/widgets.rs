//! Widgets: windows that are part of the canvas rather than on it (`open { widget }` in a rule): a clock, a system
//! monitor, a visualiser. They lie under the other windows, also right after a click, and the keyboard never goes to
//! them: not with a click, the pointer, Alt+Tab, hints or when another window closes. They get no slot in a layout, no
//! mark at the edge of the screen and no place in taskbars, and new windows open over them. The mouse works on them as
//! on any window, so they can be moved and their buttons pressed.

use crate::state::Uwc;

impl Uwc {
    /// The topmost window in view that can have the keyboard, other than `but`.
    pub fn topmost(&self, but: Option<u32>) -> Option<u32> {
        let mut from_top = self.clients.iter().rev();
        from_top.find(|c| Some(c.id) != but && !c.widget && self.visible(c)).map(|c| c.id)
    }
}
