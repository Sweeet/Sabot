//! Lets tests find elements by name. GPUI's own way, `debug_selector`, does nothing in release
//! builds, which is how the tests run on Windows.

use gpui::{Div, Stateful};

pub trait Findable {
    /// The element must be `relative`. Outside tests this does nothing.
    fn findable(self, name: impl FnOnce() -> String) -> Self;
}

macro_rules! findable {
    ($element:ty) => {
        impl Findable for $element {
            #[cfg(test)]
            fn findable(self, name: impl FnOnce() -> String) -> Self {
                gpui::ParentElement::child(self, recorder::recorder(name()))
            }

            #[cfg(not(test))]
            fn findable(self, _: impl FnOnce() -> String) -> Self {
                self
            }
        }
    };
}

findable!(Div);
findable!(Stateful<Div>);

#[cfg(test)]
pub use recorder::last_bounds;

#[cfg(test)]
mod recorder {
    use std::{cell::RefCell, collections::HashMap};

    use gpui::{Bounds, IntoElement, Pixels, Styled as _, canvas};

    thread_local! {
        /// Each test has its own thread.
        static BOUNDS: RefCell<HashMap<String, Bounds<Pixels>>> = RefCell::default();
    }

    pub fn recorder(name: String) -> impl IntoElement {
        let record = move |bounds, _: &mut _, _: &mut _| {
            BOUNDS.with_borrow_mut(|all| all.insert(name, bounds));
        };
        canvas(record, |_, _, _, _| {}).absolute().inset_0()
    }

    /// Where it was when it was last drawn, which it may not be any more.
    pub fn last_bounds(name: &str) -> Option<Bounds<Pixels>> {
        BOUNDS.with_borrow(|all| all.get(name).copied())
    }
}
