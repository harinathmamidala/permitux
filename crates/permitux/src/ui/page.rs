//! The vocabulary shared with `window.cpp`.

use permitux_core::discovery::App;
use serde::Serialize;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// Changes when a different page is shown, not when its content changes.
    pub id: String,
    pub section: String,
    /// Sections with nothing to set on this computer.
    pub hidden: Vec<&'static str>,
    pub title: String,
    pub back: bool,
    pub dirty: bool,
    /// The page has settings that are saved with a button.
    pub editable: bool,
    pub buttons: Vec<Button>,
    pub search: bool,
    /// What is being searched for.
    pub query: String,
    pub filters: Vec<&'static str>,
    pub filter: usize,
    /// Shown when there is nothing to list.
    pub empty: String,
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Button {
    pub id: String,
    pub text: String,
    pub icon: String,
}

impl Button {
    pub fn new(id: &str, text: &str, icon: &str) -> Self {
        Self { id: id.into(), text: text.into(), icon: icon.into() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Question {
    pub title: String,
    pub text: String,
    /// Label of a text field, or empty for none.
    pub field: String,
    pub buttons: Vec<Button>,
}

impl Question {
    pub fn removal(title: &str, text: &str, verb: &str) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            buttons: vec![
                Button::new("remove", verb, "edit-delete"),
                Button::new("cancel", "Cancel", "dialog-cancel"),
            ],
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Group {
    pub title: String,
    pub text: String,
    pub rows: Vec<Row>,
}

impl Group {
    pub fn new(title: &str, text: &str) -> Self {
        Self { title: title.into(), text: text.into(), rows: Vec::new() }
    }

    pub fn add(&mut self, row: Row) {
        self.rows.push(row);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    /// Only text. Clickable when the row has a key.
    #[default]
    None,
    Switch,
    Choice,
    Number,
    /// Shows or hides the rows after it.
    Expander,
}

/// One line with at most one control. Rows are hidden rather than left out
/// where possible, so that the others keep their place and keyboard focus.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    pub control: Control,
    pub key: String,
    pub icon: String,
    pub title: String,
    pub text: String,
    /// Dimmed text at the end of the line.
    pub state: String,
    pub on: bool,
    pub enabled: bool,
    pub visible: bool,
    pub options: Vec<String>,
    /// The chosen option, or the number.
    pub value: u64,
    pub min: u64,
    pub max: u64,
    pub step: u64,
    /// Key of a remove button at the end of the line.
    pub remove: String,
    pub indent: bool,
}

impl Default for Row {
    fn default() -> Self {
        Self {
            control: Control::None,
            key: String::new(),
            icon: String::new(),
            title: String::new(),
            text: String::new(),
            state: String::new(),
            on: false,
            enabled: true,
            visible: true,
            options: Vec::new(),
            value: 0,
            min: 0,
            max: 0,
            step: 1,
            remove: String::new(),
            indent: false,
        }
    }
}

impl Row {
    pub fn info(title: &str, text: &str) -> Self {
        Self { title: title.into(), text: text.into(), ..Self::default() }
    }

    pub fn warning(title: &str, text: &str) -> Self {
        Self { icon: "data-warning".into(), ..Self::info(title, text) }
    }

    pub fn link(key: &str, title: &str, text: &str, state: &str) -> Self {
        Self { key: key.into(), state: state.into(), ..Self::info(title, text) }
    }

    pub fn app(app: &App, state: &str) -> Self {
        Self {
            icon: icon(app.icon.as_deref()),
            ..Self::link(&format!("app:{}", app.id), &app.name, &app.description, state)
        }
    }

    pub fn switch(key: &str, title: &str, text: &str, on: bool) -> Self {
        Self { control: Control::Switch, key: key.into(), on, ..Self::info(title, text) }
    }

    pub fn choice(key: &str, title: &str, text: &str, options: &[&str], chosen: usize) -> Self {
        Self {
            control: Control::Choice,
            key: key.into(),
            options: options.iter().map(|s| s.to_string()).collect(),
            value: chosen as u64,
            ..Self::info(title, text)
        }
    }

    pub fn expander(part: &str, title: &str, text: &str, on: bool) -> Self {
        Self { control: Control::Expander, key: format!("open:{part}"), on, ..Self::info(title, text) }
    }

    pub fn indented(self) -> Self {
        Self { indent: true, ..self }
    }

    pub fn shown(self, visible: bool) -> Self {
        Self { visible, ..self }
    }
}

/// A theme icon name, or a file address for icons given by path.
pub fn icon(name: Option<&str>) -> String {
    match name {
        Some(i) if i.starts_with('/') => format!("file://{i}"),
        Some(i) => i.trim_end_matches(".png").trim_end_matches(".svg").into(),
        None => "application-x-executable".into(),
    }
}
