//! Saved sessions, their folders and the templates for new ones, and the file that holds them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher as _, RandomState};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use toml_edit::DocumentMut;

use crate::SavedStep;
use crate::credentials::Credentials;
use crate::folder;
use crate::session_settings::{Protocol, SessionSettings, Setting};
use crate::text_file::{Entry, TextFile, mistake, parse, write_entries};

const NAME: &str = "sessions.toml";

const HEADING: &str = "\
# Saved sessions, their folders and templates for new ones. You can edit this file while the app runs.
# In an entry you add, the id can be any text that no other entry uses.
# Passwords are never kept here.
";

const EXPORT_HEADING: &str = "\
# Exported sessions and their folders. Import this file to add them to others.
# It has no passwords.

";

/// Everything in the file, in its order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sessions {
    #[serde(rename = "folder")]
    pub folders: Vec<Folder>,
    #[serde(rename = "session")]
    pub sessions: Vec<SavedSession>,
    #[serde(rename = "template", skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<Template>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    /// The folder that this one is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// For the sessions in it, unless they have their own.
    #[serde(flatten)]
    pub settings: SessionSettings,
    /// Misspelled settings end up here, and count as mistakes.
    #[serde(flatten, skip_serializing)]
    pub unknown: BTreeMap<String, toml::Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// A name or IP address without user and port, or a serial port such as `COM3`.
    pub address: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(flatten)]
    pub settings: SessionSettings,
    /// Misspelled settings end up here, and count as mistakes.
    #[serde(flatten, skip_serializing)]
    pub unknown: BTreeMap<String, toml::Value>,
}

/// A session without an address, for devices that aren't saved.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Template {
    /// Empty for the built-in one.
    pub id: String,
    pub name: String,
    /// The one that is chosen until the user picks another.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    #[serde(flatten)]
    pub settings: SessionSettings,
    /// Misspelled settings end up here, and count as mistakes.
    #[serde(flatten, skip_serializing)]
    pub unknown: BTreeMap<String, toml::Value>,
}

impl Template {
    /// The same as another one without its saved logins, which are then asked for.
    pub fn without_logins(mut self) -> Self {
        self.settings.credential = None;
        for step in self.settings.logon_steps.iter_mut().flatten() {
            if step.credential.is_some() {
                step.credential = Some(String::new());
            }
        }
        self
    }

    pub fn has_login(&self) -> bool {
        let steps = self.settings.logon_steps.iter().flatten();
        (steps.map(|step| &step.credential))
            .chain([&self.settings.credential])
            .any(|credential| credential.as_ref().is_some_and(|id| !id.is_empty()))
    }
}

/// A new ID for a folder or session. It only has to differ from the others in one file.
pub fn new_id() -> String {
    const CHARACTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    // The standard library's hasher is the one source of chance that needs no other crate.
    let mut chance = RandomState::new().hash_one(std::time::Instant::now());
    let mut id = String::new();
    for _ in 0..10 {
        id.push(CHARACTERS[(chance % 32) as usize].into());
        chance /= 32;
    }
    id
}

impl Sessions {
    pub fn folder(&self, id: &str) -> Option<&Folder> {
        self.folders.iter().find(|folder| folder.id == id)
    }

    pub fn session(&self, id: &str) -> Option<&SavedSession> {
        self.sessions.iter().find(|session| session.id == id)
    }

    pub fn template(&self, id: &str) -> Option<&Template> {
        self.templates.iter().find(|template| template.id == id)
    }

    /// The one that is used when nobody picks another. Without any, it has no settings.
    pub fn default_template(&self) -> Template {
        let chosen = self.templates.iter().find(|template| template.default);
        chosen.cloned().unwrap_or_else(|| self.built_in_template())
    }

    pub fn built_in_template(&self) -> Template {
        // Another one can be the default.
        let other = self.templates.iter().any(|template| template.default);
        Template {
            name: if other { "Built-in" } else { "Default" }.into(),
            ..Template::default()
        }
    }

    /// Replaces the template with the same ID, or adds a new one.
    pub fn put_template(&mut self, template: Template) {
        match self.templates.iter_mut().find(|old| old.id == template.id) {
            Some(old) => *old = template,
            None => self.templates.push(template),
        }
    }

    pub fn remove_template(&mut self, id: &str) {
        self.templates.retain(|template| template.id != id);
    }

    /// `None` is the built-in one.
    pub fn use_by_default(&mut self, template: Option<&str>) {
        for known in &mut self.templates {
            known.default = Some(&*known.id) == template;
        }
    }

    /// A session's settings for other addresses, with what it gets from its folders.
    pub fn template_from(&self, session: &SavedSession) -> Template {
        let mut settings = self.settings_of(session);
        settings.jump_host = self.jump_host_of(session).map(Into::into);
        settings.credential = settings.credential.filter(|id| !id.is_empty());
        Template {
            id: new_id(),
            name: session.name.clone(),
            settings,
            ..Template::default()
        }
    }

    /// Takes away what a session's folders would give it anyway, so that it goes on following them.
    pub fn leave_to_folder(&self, session: &mut SavedSession) {
        let inherited = self.inherited(session.folder.as_deref(), session.settings.protocol);
        let own = session.settings.clone();
        for setting in own.chosen() {
            if inherited.from.contains_key(&setting) && own.same(setting, &inherited.settings) {
                (session.settings).take(setting, &SessionSettings::default());
            }
        }
    }

    /// Replaces the folder with the same ID, or adds a new one. Refused if it would end up inside
    /// itself.
    pub fn put_folder(&mut self, folder: Folder) -> bool {
        let inside = folder.parent.as_deref().is_some_and(|parent| {
            self.folder(parent).is_none() || self.is_inside(parent, &folder.id)
        });
        if !inside {
            match self.folders.iter_mut().find(|old| old.id == folder.id) {
                Some(old) => *old = folder,
                None => self.folders.push(folder),
            }
        }
        !inside
    }

    /// Replaces the session with the same ID, or adds a new one.
    pub fn put_session(&mut self, session: SavedSession) {
        match self.sessions.iter_mut().find(|old| old.id == session.id) {
            Some(old) => *old = session,
            None => self.sessions.push(session),
        }
    }

    /// Puts a folder or session into another folder, or at the top. Refused if a folder would end
    /// up inside itself.
    pub fn move_to(&mut self, id: &str, folder: Option<&str>) -> bool {
        if folder.is_some_and(|folder| self.folder(folder).is_none()) {
            return false;
        }
        if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
            session.folder = folder.map(Into::into);
            return true;
        }
        match self.folder(id).cloned() {
            Some(moved) => self.put_folder(Folder {
                parent: folder.map(Into::into),
                ..moved
            }),
            None => false,
        }
    }

    /// Removes a session, or a folder with everything in it.
    pub fn remove(&mut self, id: &str) {
        let gone = self.folders_in(id);
        self.sessions.retain(|session| {
            let folder = session.folder.as_deref();
            session.id != id && !folder.is_some_and(|folder| gone.contains(folder))
        });
        self.folders.retain(|folder| !gone.contains(&folder.id));
    }

    /// How many sessions are in a folder and the folders in it.
    pub fn count_in(&self, folder: &str) -> usize {
        let folders = self.folders_in(folder);
        let inside = |session: &&SavedSession| {
            let folder = session.folder.as_ref();
            folder.is_some_and(|folder| folders.contains(folder))
        };
        self.sessions.iter().filter(inside).count()
    }

    /// How many sessions log in with a credential, their own or a folder's, and how many templates.
    pub fn count_using(&self, credential: &str) -> (usize, usize) {
        let uses = |used: Option<&String>, steps: Option<&Vec<SavedStep>>| {
            used.is_some_and(|used| used == credential)
                || (steps.into_iter().flatten())
                    .any(|step| step.credential.as_deref() == Some(credential))
        };
        let session = |session: &&SavedSession| {
            uses(
                self.nearest(session, |settings| settings.credential.as_ref()),
                self.nearest(session, |settings| settings.logon_steps.as_ref()),
            )
        };
        let template = |Template { settings, .. }: &&Template| {
            uses(settings.credential.as_ref(), settings.logon_steps.as_ref())
        };
        (
            self.sessions.iter().filter(session).count(),
            self.templates.iter().filter(template).count(),
        )
    }

    pub fn protocol_of(&self, session: &SavedSession) -> Protocol {
        (self.nearest(session, |settings| settings.protocol)).unwrap_or_default()
    }

    /// One setting of a session, without putting all of them together.
    fn nearest<'a, T>(
        &'a self,
        session: &'a SavedSession,
        get: impl Fn(&'a SessionSettings) -> Option<T>,
    ) -> Option<T> {
        get(&session.settings).or_else(|| {
            let folder = session.folder.as_deref()?;
            self.way_up(folder).find_map(|folder| get(&folder.settings))
        })
    }

    /// The ID of the session that this one goes through, which may have been deleted. A folder's
    /// jump host can be in the folder itself, so one that leads back here doesn't count.
    pub fn jump_host_of<'a>(&'a self, session: &'a SavedSession) -> Option<&'a str> {
        let chosen = |session: &'a SavedSession| {
            let id = self.nearest(session, |settings| settings.jump_host.as_deref());
            id.filter(|id| !id.is_empty())
        };
        let jump_host = chosen(session)?;
        if session.settings.jump_host.is_some() {
            return Some(jump_host);
        }
        let mut passed = HashSet::new();
        let mut at = Some(jump_host);
        while let Some(id) = at.filter(|id| passed.insert(*id)) {
            if id == session.id {
                return None;
            }
            at = self.session(id).and_then(chosen);
        }
        Some(jump_host)
    }

    /// How many of these sessions go through one that is only in `before`, and how many templates.
    pub fn count_cut_off(&self, before: &Self) -> (usize, usize) {
        let here: HashSet<&str> = self.sessions.iter().map(|session| &*session.id).collect();
        let gone: HashSet<&str> = (before.sessions.iter().map(|session| &*session.id))
            .filter(|id| !here.contains(id))
            .collect();
        let through = |session: &&SavedSession| {
            // Cheap, and enough for almost all of them.
            let chosen = self.nearest(session, |settings| settings.jump_host.as_deref());
            chosen.is_some_and(|id| gone.contains(id)) && self.jump_host_of(session) == chosen
        };
        let template = |template: &&Template| {
            let chosen = template.settings.jump_host.as_deref();
            chosen.is_some_and(|id| gone.contains(id))
        };
        (
            self.sessions.iter().filter(through).count(),
            self.templates.iter().filter(template).count(),
        )
    }

    /// The names from the top down to a folder.
    pub fn path(&self, folder: &str) -> Vec<&str> {
        let mut path: Vec<_> = (self.way_up(folder))
            .map(|folder| folder.name.as_str())
            .collect();
        path.reverse();
        path
    }

    /// A folder, and then every folder that it is in.
    pub fn way_up<'a>(&'a self, folder: &str) -> impl Iterator<Item = &'a Folder> {
        let next = |folder: &&'a Folder| self.folder(folder.parent.as_deref()?);
        // There can't be a circle in a file that was read, and this ends in any case.
        std::iter::successors(self.folder(folder), next).take(self.folders.len())
    }

    /// A folder with everything in it and the jump hosts that it needs, or all there is. For an
    /// export, which has no templates.
    pub fn part(&self, folder: Option<&str>) -> Self {
        let Some(top) = folder else {
            return Self {
                templates: vec![],
                ..self.clone()
            };
        };
        let inside = self.folders_in(top);
        let folders = self.folders.iter().filter(|f| inside.contains(&f.id));
        let in_folder = |session: &&SavedSession| {
            let folder = session.folder.as_ref();
            folder.is_some_and(|folder| inside.contains(folder))
        };
        let mut part = Self {
            folders: folders
                .map(|folder| match folder.id == top {
                    // It keeps what it gets from the folders above it, which stay behind.
                    true => Folder {
                        parent: None,
                        settings: self.settings_in(folder),
                        ..folder.clone()
                    },
                    false => folder.clone(),
                })
                .collect(),
            sessions: self.sessions.iter().filter(in_folder).cloned().collect(),
            templates: vec![],
        };
        // The jump hosts come along, or nothing would connect elsewhere.
        let mut at = 0;
        while let Some(session) = part.sessions.get(at) {
            at += 1;
            // In here, its folders can differ from what it had.
            let own = self.session(&session.id).unwrap_or(session);
            let needed = self.jump_host_of(own).and_then(|id| self.session(id));
            if let Some(jump_host) = needed
                && part.session(&jump_host.id).is_none()
            {
                let next = self.jump_host_of(jump_host).unwrap_or_default().to_owned();
                part.sessions.push(SavedSession {
                    folder: None,
                    settings: SessionSettings {
                        jump_host: Some(next).filter(|id| !id.is_empty()),
                        ..self.settings_of(jump_host)
                    },
                    ..jump_host.clone()
                });
            }
        }
        part
    }

    /// Replaces every credential, or drops it if there is nothing to replace it with.
    pub(crate) fn change_credentials(&mut self, mut change: impl FnMut(&str) -> Option<String>) {
        let mut dropped = |settings: &mut SessionSettings| {
            for step in settings.logon_steps.iter_mut().flatten() {
                let old = step.credential.take_if(|id| !id.is_empty());
                if let Some(old) = old {
                    // Without one it would use the session's, which was never meant for it.
                    step.credential = change(&old).or_else(|| Some(String::new()));
                }
            }
            match settings.credential.as_deref() {
                None | Some("") => false,
                Some(old) => {
                    settings.credential = change(old);
                    settings.credential.is_none()
                }
            }
        };
        let folders: Vec<_> = (self.folders.iter_mut().enumerate())
            .filter_map(|(index, folder)| dropped(&mut folder.settings).then_some(index))
            .collect();
        let sessions: Vec<_> = (self.sessions.iter_mut().enumerate())
            .filter_map(|(index, session)| dropped(&mut session.settings).then_some(index))
            .collect();
        // A folder further out may have another one, which was never meant for these.
        let others = |all: &Self, folder: &Option<String>| {
            let around = all.inherited(folder.as_deref(), None).settings.credential;
            around.filter(|id| !id.is_empty()).map(|_| String::new())
        };
        for index in folders {
            self.folders[index].settings.credential = others(self, &self.folders[index].parent);
        }
        for index in sessions {
            self.sessions[index].settings.credential = others(self, &self.sessions[index].folder);
        }
    }

    /// The credentials that the last `count` sessions get from any of these folders, by ID.
    pub fn credentials_from(&self, folders: &[Folder], count: usize) -> BTreeSet<String> {
        let ids: HashSet<&str> = folders.iter().map(|folder| folder.id.as_str()).collect();
        let last = &self.sessions[self.sessions.len() - count..];
        let places: HashSet<_> = (last.iter())
            .filter_map(|session| {
                let settings = &session.settings;
                let gets = (
                    settings.credential.is_none(),
                    settings.logon_steps.is_none(),
                );
                Some((session.folder.as_deref()?, gets))
            })
            .collect();
        let credentials = |(place, (login, steps))| {
            let inherited = self.inherited(Some(place), None);
            let is_from = |setting| {
                let from = inherited.from.get(&setting);
                from.is_some_and(|from| ids.contains(&**from))
            };
            let login = login && is_from(Setting::Credential);
            let steps = steps && is_from(Setting::LogonSteps);
            let of_steps = (inherited.settings.logon_steps.into_iter().flatten())
                .filter(move |_| steps)
                .filter_map(|step| step.credential);
            (inherited.settings.credential.filter(|_| login).into_iter()).chain(of_steps)
        };
        let all = places.into_iter().flat_map(credentials);
        all.filter(|id| !id.is_empty()).collect()
    }

    /// Writes them to a file of their own, which can be imported again. Credentials are there by
    /// name, because their IDs mean nothing elsewhere. The error is a sentence for the user.
    pub fn export(&self, path: &Path, credentials: &Credentials) -> Result<(), String> {
        let mut sessions = self.clone();
        sessions.change_credentials(|id| Some(credentials.get(id)?.name.clone()));
        let text =
            toml::to_string(&sessions).map_err(|error| format!("Could not export: {error}."))?;
        TextFile::at(path.into()).write(&format!("{EXPORT_HEADING}{text}"))
    }

    /// What a session gets from the folders around it. Its own protocol is needed because a port
    /// only makes sense for one protocol.
    pub fn inherited(&self, folder: Option<&str>, protocol: Option<Protocol>) -> Inherited {
        let levels: Vec<&Folder> = folder.map_or(vec![], |folder| self.way_up(folder).collect());
        let protocol_from = |level: usize| {
            let levels = &levels[level..];
            (levels.iter().find_map(|folder| folder.settings.protocol)).unwrap_or_default()
        };
        let protocol = protocol.unwrap_or_else(|| protocol_from(0));
        let mut inherited = Inherited::default();
        for (level, folder) in levels.iter().enumerate() {
            for setting in folder.settings.chosen() {
                let counts = setting != Setting::Port || protocol_from(level) == protocol;
                if counts && !inherited.from.contains_key(&setting) {
                    inherited.settings.take(setting, &folder.settings);
                    inherited.from.insert(setting, folder.id.clone());
                }
            }
        }
        inherited
    }

    /// Everything that is set for a session, by itself or by the folders around it.
    pub fn settings_of(&self, session: &SavedSession) -> SessionSettings {
        let own = &session.settings;
        let inherited = self.inherited(session.folder.as_deref(), own.protocol);
        inherited.settings.with(own)
    }

    /// Everything that is set for a folder, by itself or by the folders around it.
    fn settings_in(&self, folder: &Folder) -> SessionSettings {
        let own = &folder.settings;
        let around = self.inherited(folder.parent.as_deref(), own.protocol);
        around.settings.with(own)
    }

    pub fn is_inside(&self, folder: &str, outer: &str) -> bool {
        self.way_up(folder).any(|folder| folder.id == outer)
    }

    /// The IDs of a folder and of all folders in it. Empty if there is no such folder.
    fn folders_in(&self, id: &str) -> HashSet<String> {
        let inside = |folder: &&Folder| self.is_inside(&folder.id, id);
        let folders = self.folders.iter().filter(inside);
        folders.map(|folder| folder.id.clone()).collect()
    }

    /// The error is the rest of a sentence, without its period.
    pub(crate) fn check(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        let folders = self.folders.iter().map(|folder| (&folder.id, &folder.name));
        let sessions = (self.sessions.iter()).map(|session| (&session.id, &session.name));
        let templates = (self.templates.iter()).map(|template| (&template.id, &template.name));
        for (id, name) in folders.chain(sessions).chain(templates) {
            if name.trim().is_empty() {
                return Err(format!("the entry with the id \"{id}\" has no name"));
            }
            if id.is_empty() {
                return Err(format!("\"{name}\" has an empty id"));
            }
            if !ids.insert(id) {
                return Err(format!("the id \"{id}\" is there twice"));
            }
        }
        let parents: HashMap<&str, Option<&str>> = (self.folders.iter())
            .map(|folder| (folder.id.as_str(), folder.parent.as_deref()))
            .collect();
        let folders = (self.folders.iter()).map(|folder| (&folder.name, &folder.unknown));
        let sessions = (self.sessions.iter()).map(|session| (&session.name, &session.unknown));
        let templates = (self.templates.iter()).map(|template| (&template.name, &template.unknown));
        for (name, unknown) in folders.chain(sessions).chain(templates) {
            if let Some(setting) = unknown.keys().next() {
                return Err(format!("\"{name}\" has an unknown setting, \"{setting}\""));
            }
        }
        let defaults = self.templates.iter().filter(|template| template.default);
        if defaults.count() > 1 {
            return Err("more than one template is the default".into());
        }
        for session in &self.sessions {
            if let Some(folder) = &session.folder
                && !parents.contains_key(folder.as_str())
            {
                let name = &session.name;
                return Err(format!(
                    "\"{name}\" is in the folder \"{folder}\", which isn't there"
                ));
            }
        }
        for folder in &self.folders {
            let (mut at, mut steps) = (folder.parent.as_deref(), 0);
            while let Some(parent) = at {
                let name = &folder.name;
                let Some(next) = parents.get(parent) else {
                    return Err(format!(
                        "\"{name}\" is in the folder \"{parent}\", which isn't there"
                    ));
                };
                steps += 1;
                if steps > parents.len() {
                    return Err(format!("the folder \"{name}\" is inside itself"));
                }
                at = *next;
            }
        }
        self.check_jump_hosts()
    }

    /// The error is the rest of a sentence, without its period.
    pub fn check_jump_hosts(&self) -> Result<(), String> {
        // What a folder says can't lead back here. See [`Self::jump_host_of`].
        let jump_hosts: HashMap<&str, &str> = (self.sessions.iter())
            .filter_map(|session| Some((&*session.id, session.settings.jump_host.as_deref()?)))
            .collect();
        for session in &self.sessions {
            let (mut at, mut steps) = (jump_hosts.get(&*session.id), 0);
            while let Some(jump_host) = at {
                steps += 1;
                if *jump_host == session.id || steps > jump_hosts.len() {
                    let name = &session.name;
                    return Err(format!("the jump hosts of \"{name}\" lead back to it"));
                }
                at = jump_hosts.get(jump_host);
            }
        }
        Ok(())
    }
}

/// What the folders around a session set for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inherited {
    pub settings: SessionSettings,
    /// The ID of the folder that each setting comes from.
    pub from: HashMap<Setting, String>,
}

#[derive(Clone, Debug)]
pub struct SessionsFile(TextFile);

impl SessionsFile {
    /// `None` if the system doesn't say where the user's settings go.
    pub fn find() -> Option<Self> {
        Some(Self::at(folder()?.join(NAME)))
    }

    pub fn at(path: PathBuf) -> Self {
        Self(TextFile::at(path))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// Nothing if there is no file yet. The error is a sentence for the user.
    pub fn read(&self) -> Result<Sessions, String> {
        match self.0.text()? {
            Some(text) => read(&text),
            None => Ok(Sessions::default()),
        }
    }

    /// Changes what is in the file now, and returns all of it. Comments, order and every entry that
    /// stays the same are kept as they are. A file with a mistake in it is left alone.
    pub fn change(&self, change: impl FnOnce(&mut Sessions)) -> Result<Sessions, String> {
        // Two changes at once would each write back what they read.
        static CHANGING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = CHANGING.lock().unwrap_or_else(|error| error.into_inner());

        let text = self.0.text()?;
        let is_new = text.is_none();
        let text = text.unwrap_or_default();
        let old = read(&text)?;
        let mut new = old.clone();
        change(&mut new);
        if new == old {
            return Ok(new);
        }
        new.check()
            .map_err(|error| format!("{NAME} did not change, because {error}."))?;
        let mut document: DocumentMut =
            text.parse().map_err(|error| mistake(NAME, &text, &error))?;
        write_entries(NAME, &mut document, "folder", &old.folders, &new.folders)?;
        write_entries(NAME, &mut document, "session", &old.sessions, &new.sessions)?;
        let (before, after) = (&old.templates, &new.templates);
        write_entries(NAME, &mut document, "template", before, after)?;
        let heading = if is_new { HEADING } else { "" };
        self.0.write(&format!("{heading}{document}"))?;
        Ok(new)
    }
}

fn read(text: &str) -> Result<Sessions, String> {
    let sessions: Sessions = parse(NAME, text)?;
    sessions
        .check()
        .map_err(|error| format!("{NAME}: {error}."))?;
    Ok(sessions)
}

impl Entry for Folder {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Entry for Template {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Entry for SavedSession {
    fn id(&self) -> &str {
        &self.id
    }
}
