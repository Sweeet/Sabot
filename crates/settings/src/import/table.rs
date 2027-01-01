//! Tables as text, with a column for each thing about a session.

use std::net::IpAddr;

use super::{Builder, Found, port, split};
use crate::session_settings::{Protocol, SessionSettings};

/// What a column can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Folder,
    Address,
    Port,
    User,
    Protocol,
    Notes,
}

impl Column {
    pub const ALL: [Self; 7] = [
        Self::Name,
        Self::Folder,
        Self::Address,
        Self::Port,
        Self::User,
        Self::Protocol,
        Self::Notes,
    ];

    /// The names that files use for it, in small letters and without spaces or signs. Earlier ones
    /// win when a file has several.
    fn names(self) -> &'static [&'static str] {
        match self {
            Self::Name => &[
                "name",
                "sessionname",
                "session",
                "displayname",
                "label",
                "title",
                "devicename",
                "device",
                "node",
                "sysname",
                "hostname",
                "host",
            ],
            Self::Folder => &[
                "folder",
                "folderpath",
                "foldername",
                "path",
                "group",
                "grouppath",
                "groupname",
                "site",
                "location",
            ],
            Self::Address => &[
                "address",
                "ipaddress",
                "ip",
                "ipv4",
                "ipv4address",
                "managementip",
                "managementaddress",
                "managementipaddress",
                "mgmtip",
                "mgmtaddress",
                "primaryip",
                "hostnameorip",
                "fqdn",
                "hostname",
                "host",
                "ipv6",
                "ipv6address",
                "dnsname",
                "server",
                "target",
            ],
            Self::Port => &["port", "portnumber", "tcpport"],
            Self::User => &["user", "username", "login", "loginname", "userid"],
            Self::Protocol => &["protocol", "protocolname", "proto", "connectiontype"],
            Self::Notes => &[
                "notes",
                "note",
                "description",
                "desc",
                "comment",
                "comments",
                "remarks",
            ],
        }
    }
}

/// Which column of the file holds each thing, in the order of [`Column::ALL`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Columns([Option<usize>; 7]);

impl Columns {
    pub fn get(&self, column: Column) -> Option<usize> {
        self.0[column as usize]
    }

    /// A column of the file holds one thing at most.
    pub fn set(&mut self, column: Column, place: Option<usize>) {
        for other in &mut self.0 {
            *other = other.filter(|other| Some(*other) != place);
        }
        self.0[column as usize] = place;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    /// The name of each column.
    pub header: Vec<String>,
    /// A row can be shorter than the header.
    pub rows: Vec<Vec<String>>,
}

impl Table {
    pub(super) fn read(text: &str) -> Result<Self, String> {
        let first = text.lines().next().unwrap_or_default();
        let count = |delimiter: &char| first.matches(*delimiter).count();
        // Excel uses a semicolon in many countries. With none of them, there is one column.
        let delimiter = [';', '\t', ',']
            .into_iter()
            .max_by_key(count)
            .unwrap_or(',');
        let mut rows = cells(text, delimiter)?;
        rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
        if rows.is_empty() {
            return Err("This file is empty.".into());
        }
        // A plain list of addresses has no header.
        let is_address = |cell: &String| {
            let host = split(cell, &mut SessionSettings::default());
            host.is_some_and(|host| host.parse::<IpAddr>().is_ok())
        };
        let header = if rows[0].iter().any(is_address) {
            let count = rows.iter().map(Vec::len).max().unwrap_or_default();
            (1..=count)
                .map(|number| format!("Column {number}"))
                .collect()
        } else {
            rows.remove(0)
        };
        if rows.is_empty() {
            return Err("This file has no sessions below its first line.".into());
        }
        Ok(Self { header, rows })
    }

    /// Finds the columns by their names.
    pub fn guess(&self) -> Columns {
        let names: Vec<_> = self.header.iter().map(|name| simple(name)).collect();
        let mut columns = Columns::default();
        // "Hostname" is the address, unless another column has one. Then it is the name.
        let order = Column::ALL
            .into_iter()
            .filter(|column| *column != Column::Address);
        for column in std::iter::once(Column::Address).chain(order) {
            let free = |place: &usize| !columns.0.contains(&Some(*place));
            let place = (column.names().iter())
                .find_map(|known| names.iter().position(|name| name == known).filter(free));
            columns.0[column as usize] = place;
        }
        if columns.get(Column::Address).is_none() {
            let is_address = |cell: &String| cell.parse::<IpAddr>().is_ok();
            let place = self.rows[0].iter().position(is_address);
            columns.set(Column::Address, place);
        }
        columns
    }

    /// Without a column for the address, nothing is found.
    pub fn sessions(&self, columns: &Columns) -> Found {
        let mut builder = Builder::default();
        if columns.get(Column::Address).is_none() {
            return builder.found;
        }
        let is_password = |place: &usize| {
            let name = simple(&self.header[*place]);
            (["password", "passwd", "passphrase", "secret"].iter()).any(|word| name.contains(word))
                || name == "pwd"
        };
        let others = (0..self.header.len()).filter(|place| !columns.0.contains(&Some(*place)));
        let (passwords, others): (Vec<_>, Vec<_>) = others.partition(is_password);
        for row in &self.rows {
            let cell = |place: usize| row.get(place).map_or("", String::as_str);
            let get = |column| columns.get(column).map_or("", cell);
            for place in &others {
                if !cell(*place).is_empty() {
                    builder.leave_out(&self.header[*place]);
                }
            }
            let has_password = passwords.iter().any(|place| !cell(*place).is_empty());
            builder.found.passwords += usize::from(has_password);

            let name = match get(Column::Name) {
                "" => get(Column::Address),
                name => name,
            };
            let port_cell = get(Column::Port);
            let mut settings = SessionSettings {
                port: port(port_cell),
                user: Some(get(Column::User))
                    .filter(|user| !user.is_empty())
                    .map(Into::into),
                ..SessionSettings::default()
            };
            if settings.port.is_none() && !port_cell.is_empty() {
                let why = "not a valid port";
                builder.found.skip(name, why);
                continue;
            }
            let protocol = get(Column::Protocol);
            settings.protocol = match simple(protocol).as_str() {
                // Port 23 is for nothing else.
                "" if settings.port == Some(23) => Some(Protocol::Telnet),
                "" | "ssh" | "ssh2" | "sshv2" => None,
                "telnet" => Some(Protocol::Telnet),
                "serial" | "com" | "console" => Some(Protocol::Serial),
                _ => {
                    let why = format!("{protocol} isn't supported");
                    builder.found.skip(name, why);
                    continue;
                }
            };
            let path: Vec<_> = get(Column::Folder).split(['/', '\\']).collect();
            let notes = get(Column::Notes);
            builder.add(&path, name, get(Column::Address), notes, settings);
        }
        builder.found
    }
}

fn simple(name: &str) -> String {
    let chars = name.chars().filter(|char| char.is_alphanumeric());
    chars.flat_map(char::to_lowercase).collect()
}

/// Splits text into rows of trimmed cells. A cell in quotes can hold anything, with its own quotes
/// doubled.
fn cells(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, String> {
    let (mut rows, mut row, mut cell) = (vec![], vec![], String::new());
    let mut line = 1;
    let mut quoted_since = None;
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        line += usize::from(char == '\n');
        match (char, quoted_since) {
            ('"', Some(_)) if chars.next_if_eq(&'"').is_some() => cell.push('"'),
            ('"', Some(_)) => quoted_since = None,
            (char, Some(_)) => cell.push(char),
            ('"', None) if cell.trim().is_empty() => quoted_since = Some(line),
            ('\n', None) => {
                row.push(std::mem::take(&mut cell).trim().to_owned());
                rows.push(std::mem::take(&mut row));
            }
            (char, None) if char == delimiter => {
                row.push(std::mem::take(&mut cell).trim().to_owned());
            }
            (char, None) => cell.push(char),
        }
    }
    if let Some(line) = quoted_since {
        return Err(format!("The quote that starts in line {line} never ends."));
    }
    row.push(cell.trim().to_owned());
    rows.push(row);
    Ok(rows)
}
