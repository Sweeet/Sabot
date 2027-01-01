//! What the session editor shows and changes: the settings of one entry or of several, with what
//! they get from their folders.

use std::collections::{HashMap, HashSet};

use settings::{
    Folder, Inherited, Protocol, SavedSession, SessionSettings, Sessions, Setting, Template,
};

/// A session or folder that is being edited, as it was when the editor opened.
#[derive(Clone, Default)]
struct Entry {
    own: SessionSettings,
    /// The folder that it is in.
    folder: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The name of a folder.
    Folder(String),
    /// `settings.toml`, or what it leaves out.
    Settings,
}

pub struct Values {
    entries: Vec<Entry>,
    /// What `settings.toml` has, for serial connections and for others.
    usual: [SessionSettings; 2],
    /// What the user chose here. One that is touched but not set goes back to the folder's.
    chosen: SessionSettings,
    touched: HashSet<Setting>,
    // The rest follows from the above.
    shown: SessionSettings,
    several: HashSet<Setting>,
    own: HashSet<Setting>,
    below: HashSet<Setting>,
    sources: HashMap<Setting, Source>,
    protocols: Vec<Protocol>,
}

impl Values {
    /// `usual` has what `settings.toml` says for serial connections, and then for others.
    pub fn new(
        entries: impl IntoIterator<Item = (SessionSettings, Option<String>)>,
        usual: [SessionSettings; 2],
        all: &Sessions,
    ) -> Self {
        let entry = |(own, folder)| Entry { own, folder };
        let mut values = Self {
            entries: entries.into_iter().map(entry).collect(),
            usual,
            chosen: SessionSettings::default(),
            touched: HashSet::new(),
            shown: SessionSettings::default(),
            several: HashSet::new(),
            own: HashSet::new(),
            below: HashSet::new(),
            sources: HashMap::new(),
            protocols: vec![],
        };
        values.update(all);
        values
    }

    /// Chooses a value for everything that is edited.
    pub fn set(&mut self, setting: Setting, value: &SessionSettings, all: &Sessions) {
        self.chosen.take(setting, value);
        self.touched.insert(setting);
        self.update(all);
    }

    /// Goes back to what the folder says.
    pub fn reset(&mut self, setting: Setting, all: &Sessions) {
        self.set(setting, &SessionSettings::default(), all);
    }

    /// Puts everything into another folder, which can change what it gets.
    pub fn move_to(&mut self, folder: Option<&str>, all: &Sessions) {
        for entry in &mut self.entries {
            entry.folder = folder.map(Into::into);
        }
        self.update(all);
    }

    /// Starts from other settings, and keeps what the user chose here.
    pub fn start_from(&mut self, own: SessionSettings, all: &Sessions) {
        for entry in &mut self.entries {
            entry.own = own.clone();
        }
        self.update(all);
    }

    /// As if the user hadn't chosen anything for it.
    pub fn forget(&mut self, setting: Setting, all: &Sessions) {
        self.touched.remove(&setting);
        self.update(all);
    }

    fn update(&mut self, all: &Sessions) {
        let mut inherited: HashMap<(Option<&str>, Option<Protocol>), Inherited> = HashMap::new();
        self.several.clear();
        self.own.clear();
        self.below.clear();
        self.sources.clear();
        self.protocols.clear();
        let mut first: Option<SessionSettings> = None;
        for entry in &self.entries {
            let mut own = entry.own.clone();
            for setting in &self.touched {
                own.take(*setting, &self.chosen);
            }
            let folder = entry.folder.as_deref();
            let from = (inherited.entry((folder, own.protocol)))
                .or_insert_with(|| all.inherited(folder, own.protocol));
            let protocol = own.protocol.or(from.settings.protocol).unwrap_or_default();
            if !self.protocols.contains(&protocol) {
                self.protocols.push(protocol);
            }
            self.own.extend(own.chosen());
            self.below.extend(from.from.keys());
            let usual = &self.usual[usize::from(protocol != Protocol::Serial)];
            let counts = usual.clone().with(&from.settings).with(&own);
            let Some(first) = &first else {
                first = Some(counts);
                continue;
            };
            for setting in Setting::all() {
                if !counts.same(setting, first) {
                    self.several.insert(setting);
                }
            }
        }
        // The protocols keep one order, whichever session comes first.
        self.protocols.sort_by_key(|protocol| *protocol as u8);
        let Some(first) = first else {
            return;
        };
        self.shown = first;
        for setting in &self.several {
            self.shown.take(*setting, &SessionSettings::default());
        }
        for setting in Setting::all() {
            if self.own.contains(&setting) || self.several.contains(&setting) {
                continue;
            }
            let mut ids = (inherited.values()).map(|inherited| inherited.from.get(&setting));
            let id = ids.next().flatten();
            // The same value can come from different folders.
            if ids.any(|other| other != id) {
                continue;
            }
            let source = match id {
                Some(id) => all.folder(id).map(|f| Source::Folder(f.name.clone())),
                None => (self.usual[1].has(setting)).then_some(Source::Settings),
            };
            if let Some(source) = source {
                self.sources.insert(setting, source);
            }
        }
    }

    /// What counts, unless it is different for several entries.
    pub fn shown(&self) -> &SessionSettings {
        &self.shown
    }

    pub fn is_several(&self, setting: Setting) -> bool {
        self.several.contains(&setting)
    }

    /// Whether any of the entries has its own value.
    pub fn is_own(&self, setting: Setting) -> bool {
        self.own.contains(&setting)
    }

    /// Whether a folder around any of the entries has a value.
    pub fn is_below(&self, setting: Setting) -> bool {
        self.below.contains(&setting)
    }

    pub fn source(&self, setting: Setting) -> Option<&Source> {
        self.sources.get(&setting)
    }

    /// The ones in use.
    pub fn protocols(&self) -> &[Protocol] {
        &self.protocols
    }

    /// Whether the user chose a value for it, instead of going back to the folder's.
    pub fn is_touched_and_set(&self, setting: Setting) -> bool {
        self.is_touched(setting) && self.chosen.has(setting)
    }

    pub fn is_touched(&self, setting: Setting) -> bool {
        self.touched.contains(&setting)
    }

    /// What the user chose, and for which settings. Ones that `keep` refuses are left out.
    pub fn changes(&self, keep: impl Fn(Setting) -> bool) -> Changes {
        let touched = Setting::all().filter(|setting| self.touched.contains(setting));
        Changes {
            values: self.chosen.clone(),
            settings: touched.filter(|setting| keep(*setting)).collect(),
        }
    }
}

/// New values for some settings. The others stay as they are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    values: SessionSettings,
    settings: Vec<Setting>,
}

impl Changes {
    pub fn set(&mut self, setting: Setting, value: &SessionSettings) {
        self.values.take(setting, value);
        if !self.settings.contains(&setting) {
            self.settings.push(setting);
        }
    }

    pub fn apply(&self, settings: &mut SessionSettings) {
        for setting in &self.settings {
            settings.take(*setting, &self.values);
        }
    }
}

/// What the editor was opened for.
#[derive(Clone)]
pub enum Editing {
    Session {
        session: Box<SavedSession>,
        is_new: bool,
    },
    Folder(Box<Folder>),
    Template {
        template: Box<Template>,
        is_new: bool,
    },
    /// Several sessions, by their IDs.
    Sessions(Vec<String>),
}

/// What the editor saves.
#[derive(Clone)]
pub struct Edit {
    pub what: Editing,
    pub changes: Changes,
    /// Another folder for it, if one was chosen.
    pub folder: Option<Option<String>>,
}

impl Edit {
    /// Only what was changed here is written, so a change from an editor meanwhile stays.
    pub fn apply(&self, all: &mut Sessions) {
        let moved = |folder: &mut Option<String>| {
            if let Some(chosen) = &self.folder {
                folder.clone_from(chosen);
            }
        };
        match &self.what {
            Editing::Session { session, .. } => {
                let old = all.session(&session.id).cloned();
                let old = old.unwrap_or_else(|| (**session).clone());
                let mut new = SavedSession {
                    name: session.name.clone(),
                    address: session.address.clone(),
                    notes: session.notes.clone(),
                    ..old
                };
                moved(&mut new.folder);
                self.changes.apply(&mut new.settings);
                all.put_session(new);
            }
            Editing::Folder(folder) => {
                let old = all.folder(&folder.id).cloned();
                let mut new = old.unwrap_or_else(|| (**folder).clone());
                new.name.clone_from(&folder.name);
                moved(&mut new.parent);
                self.changes.apply(&mut new.settings);
                all.put_folder(new);
            }
            Editing::Template { template, .. } => {
                let old = all.template(&template.id).cloned();
                let mut new = old.unwrap_or_else(|| (**template).clone());
                new.name.clone_from(&template.name);
                self.changes.apply(&mut new.settings);
                all.put_template(new);
            }
            Editing::Sessions(ids) => {
                let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
                let edited = all.sessions.iter_mut().filter(|s| ids.contains(&*s.id));
                for session in edited {
                    moved(&mut session.folder);
                    self.changes.apply(&mut session.settings);
                }
            }
        }
    }

    /// What to show in the tree afterwards.
    pub fn id(&self) -> Option<&str> {
        match &self.what {
            Editing::Session { session, .. } => Some(&session.id),
            Editing::Folder(folder) => Some(&folder.id),
            Editing::Template { template, .. } => Some(&template.id),
            Editing::Sessions(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(change: impl Fn(&mut SessionSettings)) -> SessionSettings {
        let mut settings = SessionSettings::default();
        change(&mut settings);
        settings
    }

    fn user(name: &str) -> SessionSettings {
        with(|settings| settings.user = Some(name.into()))
    }

    fn session(id: &str, folder: Option<&str>, settings: SessionSettings) -> SavedSession {
        SavedSession {
            id: id.into(),
            name: id.into(),
            folder: folder.map(Into::into),
            address: "192.0.2.1".into(),
            settings,
            ..SavedSession::default()
        }
    }

    fn example() -> Sessions {
        let folder = |id: &str, name: &str, parent: Option<&str>, settings| Folder {
            id: id.into(),
            name: name.into(),
            parent: parent.map(Into::into),
            settings,
            ..Folder::default()
        };
        Sessions {
            folders: vec![
                folder("lab", "Lab", None, user("lab")),
                folder("rack", "Rack 2", Some("lab"), SessionSettings::default()),
                folder("core", "Core", None, user("core")),
            ],
            sessions: vec![
                session("a", Some("rack"), SessionSettings::default()),
                session("b", Some("rack"), user("own")),
                session("c", Some("core"), SessionSettings::default()),
                session("d", None, with(|all| all.protocol = Some(Protocol::Telnet))),
            ],
            ..Sessions::default()
        }
    }

    fn edit(ids: &[&str], all: &Sessions) -> Values {
        let sessions = ids.iter().map(|id| all.session(id).unwrap());
        let entries = sessions.map(|session| (session.settings.clone(), session.folder.clone()));
        let usual = with(|settings| settings.font_size = Some(13.));
        Values::new(entries, [usual.clone(), usual], all)
    }

    #[test]
    fn one_session_shows_where_each_value_comes_from() {
        let all = example();
        let mut values = edit(&["a"], &all);
        let lab = Source::Folder("Lab".into());
        assert_eq!(values.shown().user.as_deref(), Some("lab"));
        assert_eq!(values.source(Setting::User), Some(&lab));
        assert_eq!(values.source(Setting::FontSize), Some(&Source::Settings));
        assert_eq!(values.source(Setting::Port), None);

        values.set(Setting::User, &user("me"), &all);
        assert!(values.is_own(Setting::User) && values.is_below(Setting::User));
        assert_eq!(values.source(Setting::User), None);
        values.reset(Setting::User, &all);
        assert_eq!(values.source(Setting::User), Some(&lab));
        values.move_to(Some("core"), &all);
        assert_eq!(values.shown().user.as_deref(), Some("core"));
    }

    #[test]
    fn several_sessions_show_what_they_share() {
        let all = example();
        let mut values = edit(&["a", "b", "c", "d"], &all);
        assert!(values.is_several(Setting::User) && values.is_several(Setting::Protocol));
        assert!(!values.is_several(Setting::FontSize));
        assert_eq!(values.shown().user, None);
        assert_eq!(values.protocols(), [Protocol::Ssh, Protocol::Telnet]);
        values.set(Setting::User, &user("all"), &all);
        assert!(!values.is_several(Setting::User));
        values.reset(Setting::User, &all);
        assert!(values.is_several(Setting::User) && !values.is_own(Setting::User));

        // The same value for other reasons.
        let values = edit(&["a", "a"], &all);
        assert_eq!(values.shown().user.as_deref(), Some("lab"));
    }

    #[test]
    fn bulk_edit_changes_nothing_else() {
        let mut all = example();
        let before = all.clone();
        let mut values = edit(&["a", "b"], &all);
        values.set(
            Setting::IdleMinutes,
            &with(|s| s.idle_minutes = Some(9)),
            &all,
        );
        values.reset(Setting::User, &all);
        let edit = Edit {
            what: Editing::Sessions(vec!["a".into(), "b".into(), "gone".into()]),
            changes: values.changes(|_| true),
            folder: None,
        };
        edit.apply(&mut all);
        let mut expected = before.clone();
        for session in &mut expected.sessions[..2] {
            session.settings = with(|settings| settings.idle_minutes = Some(9));
        }
        assert_eq!(all, expected);

        let moved = Edit {
            changes: Changes::default(),
            folder: Some(Some("core".into())),
            ..edit
        };
        moved.apply(&mut all);
        assert_eq!(all.count_in("core"), 3);
        assert_eq!(all.sessions[3], before.sessions[3]);
    }

    /// The form does this at every key.
    #[test]
    #[ignore = "speed check"]
    fn speed_of_editing_thousands() {
        let mut all = example();
        all.sessions = (0..10_000)
            .map(|index| session(&index.to_string(), Some("rack"), user(&index.to_string())))
            .collect();
        let entries = (all.sessions.iter()).map(|s| (s.settings.clone(), s.folder.clone()));
        let usual = [SessionSettings::default(), SessionSettings::default()];
        let mut values = Values::new(entries, usual, &all);
        let fastest = (0..5)
            .map(|_| {
                let started = std::time::Instant::now();
                values.set(Setting::Font, &SessionSettings::default(), &all);
                started.elapsed()
            })
            .min()
            .unwrap();
        println!("editing 10,000 sessions at once: {fastest:?}");
        assert!(fastest.as_millis() < 50, "{fastest:?}");
    }
}
