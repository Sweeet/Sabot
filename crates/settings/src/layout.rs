//! How a window is arranged: the panels around the terminals, and the tabs.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::text_file::{TextFile, parse};
use crate::{SessionSettings, folder};

/// Where a panel can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Edge {
    Left,
    Right,
    /// Under the terminals.
    Below,
}

impl Edge {
    pub const ALL: [Self; 3] = [Self::Left, Self::Right, Self::Below];
}

/// The panels at one edge of the terminals.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Side {
    pub shown: bool,
    /// Its width, or its height below the terminals. In pixels, before display scaling.
    pub size: f32,
    /// The headings of the panels that were put here, in order. The others are where they start.
    pub panels: Vec<String>,
}

impl Default for Side {
    fn default() -> Self {
        Self {
            shown: true,
            size: 260.,
            panels: vec![],
        }
    }
}

/// The panels around the terminals. They are known by their headings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Panels {
    /// The ones that aren't folded.
    pub open: Vec<String>,
    /// How the open ones share the room, once somebody has dragged a line between two of them.
    pub shares: BTreeMap<String, f32>,
    pub left: Side,
    pub right: Side,
    pub below: Side,
}

impl Default for Panels {
    fn default() -> Self {
        let side = |size| Side {
            size,
            ..Side::default()
        };
        Self {
            open: vec!["Sessions".into()],
            shares: BTreeMap::new(),
            left: side(190.),
            right: side(260.),
            // Nothing takes room from the terminals until it is wanted.
            below: Side {
                shown: false,
                ..side(120.)
            },
        }
    }
}

impl Panels {
    pub fn side(&self, edge: Edge) -> &Side {
        match edge {
            Edge::Left => &self.left,
            Edge::Right => &self.right,
            Edge::Below => &self.below,
        }
    }

    pub fn side_mut(&mut self, edge: Edge) -> &mut Side {
        match edge {
            Edge::Left => &mut self.left,
            Edge::Right => &mut self.right,
            Edge::Below => &mut self.below,
        }
    }

    /// Where somebody put a panel, and its place there.
    fn chosen(&self, name: &str) -> Option<(Edge, usize)> {
        Edge::ALL.into_iter().find_map(|edge| {
            let panels = &self.side(edge).panels;
            Some((edge, panels.iter().position(|panel| panel == name)?))
        })
    }

    /// Where a panel is that starts at `home`.
    pub fn edge_of(&self, name: &str, home: Edge) -> Edge {
        self.chosen(name).map_or(home, |(edge, _)| edge)
    }

    /// The panels at an edge, in order. `all` has every panel with the edge where it starts.
    pub fn at<'a>(&self, edge: Edge, all: &[(&'a str, Edge)]) -> Vec<&'a str> {
        let mut here: Vec<_> = (all.iter())
            .filter(|(name, home)| self.edge_of(name, *home) == edge)
            .map(|(name, _)| *name)
            .collect();
        // The sort keeps the order of those that nobody moved, which come last.
        here.sort_by_key(|name| self.chosen(name).map_or(usize::MAX, |(_, place)| place));
        here
    }

    /// Puts a panel before the one at `place` there, counted as they are now, and shows it.
    pub fn put(&mut self, name: &str, edge: Edge, place: usize, all: &[(&str, Edge)]) {
        let here = self.at(edge, all);
        let after = here.into_iter().skip(place).find(|panel| *panel != name);
        // Everybody gets a fixed place, so that the order stays what the user saw.
        for edge in Edge::ALL {
            let order = self.at(edge, all).into_iter().map(Into::into).collect();
            let old = std::mem::replace(&mut self.side_mut(edge).panels, order);
            // Another version of the app may know these.
            let unknown = old
                .into_iter()
                .filter(|old| !all.iter().any(|(n, _)| n == old));
            let unknown: Vec<_> = unknown.collect();
            self.side_mut(edge).panels.extend(unknown);
        }
        for edge in Edge::ALL {
            self.side_mut(edge).panels.retain(|panel| panel != name);
        }
        let side = self.side_mut(edge);
        let place = after.and_then(|after| side.panels.iter().position(|panel| panel == after));
        let place = place.unwrap_or(side.panels.len());
        side.panels.insert(place, name.into());
        side.shown = true;
    }
}

/// The tab groups of a window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Pane {
    Split {
        /// One below the other, instead of side by side.
        stacked: bool,
        /// In pixels, in the window as it was.
        sizes: Vec<f32>,
        parts: Vec<Pane>,
    },
    Tabs {
        /// The place of the one that is on screen.
        shown: usize,
        tabs: Vec<SavedTab>,
    },
}

impl Default for Pane {
    fn default() -> Self {
        Self::Tabs {
            shown: 0,
            tabs: vec![],
        }
    }
}

impl Pane {
    /// From left to right and from top to bottom.
    pub fn all_tabs(&self) -> Vec<&SavedTab> {
        match self {
            Self::Split { parts, .. } => parts.iter().flat_map(Self::all_tabs).collect(),
            Self::Tabs { tabs, .. } => tabs.iter().collect(),
        }
    }
}

/// What a tab is opened with again. It has one of the first three, or the user's own shell.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTab {
    /// The ID of a saved session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Of a device that isn't saved, or a serial port.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// One of the shells on this computer, by its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// A program with its arguments.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub program: Vec<String>,
    /// What it was called.
    pub name: String,
    /// The user gave it the name.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub renamed: bool,
    /// Wait for the user before connecting.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
    /// The tab that had the keyboard.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub in_use: bool,
    /// Goes with an address.
    #[serde(skip_serializing_if = "is_default")]
    pub settings: SessionSettings,
}

fn is_default(settings: &SessionSettings) -> bool {
    *settings == SessionSettings::default()
}

impl SavedTab {
    /// Whether both lead to the same place in the same way.
    pub fn same_device(&self, other: &Self) -> bool {
        let what = |tab: &Self| Self {
            name: String::new(),
            renamed: false,
            waits: false,
            in_use: false,
            ..tab.clone()
        };
        what(self) == what(other)
    }
}

/// A window that was open, for the next start.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWindow {
    /// Tells it from the other ones while the app runs.
    #[serde(skip)]
    pub id: u64,
    /// The left and top edge, the width and the height.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<[f32; 4]>,
    pub maximized: bool,
    pub tabs: Pane,
}

/// Panels and tabs that the user gave a name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedLayout {
    pub name: String,
    pub panels: Panels,
    pub tabs: Pane,
}

const NAME: &str = "layouts.toml";

#[derive(Clone, Debug)]
pub struct LayoutsFile(TextFile);

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Layouts {
    layouts: Vec<SavedLayout>,
}

/// Two changes at once would each write back what they read.
static CHANGING: Mutex<()> = Mutex::new(());

impl LayoutsFile {
    /// `None` if the system doesn't say where the user's settings go.
    pub fn find() -> Option<Self> {
        Some(Self(TextFile::at(folder()?.join(NAME))))
    }

    pub fn at(path: std::path::PathBuf) -> Self {
        Self(TextFile::at(path))
    }

    /// Sorted by name. The error is a sentence for the user.
    pub fn read(&self) -> Result<Vec<SavedLayout>, String> {
        let text = self.0.text()?.unwrap_or_default();
        let mut layouts = parse::<Layouts>(NAME, &text)?.layouts;
        layouts.sort_by_key(|layout| layout.name.to_lowercase());
        Ok(layouts)
    }

    /// Replaces the one with the same name, and returns all of them.
    pub fn save(&self, layout: SavedLayout) -> Result<Vec<SavedLayout>, String> {
        self.change(|layouts| {
            layouts.retain(|old| old.name != layout.name);
            layouts.push(layout);
        })
    }

    pub fn delete(&self, name: &str) -> Result<Vec<SavedLayout>, String> {
        self.change(|layouts| layouts.retain(|layout| layout.name != name))
    }

    /// A file with a mistake in it is left alone.
    fn change(
        &self,
        change: impl FnOnce(&mut Vec<SavedLayout>),
    ) -> Result<Vec<SavedLayout>, String> {
        let _one_at_a_time = CHANGING.lock().unwrap_or_else(|error| error.into_inner());
        let mut layouts = self.read()?;
        change(&mut layouts);
        let text = toml::to_string(&Layouts { layouts }).map_err(|error| error.to_string())?;
        self.0.write(&format!(
            "# Layouts that were saved by name. Sabot writes this file itself.\n{text}"
        ))?;
        self.read()
    }
}
