//! The icons in the app: the ones that GPUI Kit's own parts use, and the few others that we need.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};
use gpui_kit::assets::Assets;

gpui_kit::assets::icon_assets!(Others, [KeyRound, Lock, LockOpen, SquareMenu]);

/// The signs of marked sessions. They are filled, so that they can be seen when they are small.
pub const TRIANGLE: &str = "marks/triangle.svg";
pub const FLAG: &str = "marks/flag.svg";

const OURS: [(&str, &[u8]); 2] = [
    (
        TRIANGLE,
        include_bytes!("../../../assets/marks/triangle.svg"),
    ),
    (FLAG, include_bytes!("../../../assets/marks/flag.svg")),
];

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, icon)) = OURS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(icon)));
        }
        match Others.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut icons = Assets.list(path)?;
        icons.extend(Others.list(path)?);
        let ours = OURS.iter().filter(|(name, _)| name.starts_with(path));
        icons.extend(ours.map(|(name, _)| SharedString::from(*name)));
        Ok(icons)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::assets::IconName;

    use super::*;

    #[test]
    fn all_kinds_are_there() {
        for path in [TRIANGLE, FLAG] {
            assert!(Icons.load(path).unwrap().is_some(), "{path}");
        }
        for icon in [
            IconName::KeyRound,
            IconName::Lock,
            IconName::LockOpen,
            IconName::PanelBottom,
            IconName::PanelRight,
            IconName::Settings,
            IconName::SquareMenu,
        ] {
            let path = icon.path();
            assert!(Icons.load(&path).unwrap().is_some(), "{path}");
        }
    }
}
