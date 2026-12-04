//! Wayhint's config file as the page sees it: settings by `"table.key"`,
//! with JSON values. Edits change values in place and keep the rest of the
//! file, comments and order included.

use serde_json::{Map, Value};
use toml_edit::{Array, DocumentMut, Item, Table};

/// Every setting the defaults file lists, with its default. Its settings
/// are commented out, one a line: `# key = value  # what it does`.
pub fn defaults(text: &str) -> Map<String, Value> {
    let mut table = "";
    let mut found = Map::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            table = name;
            continue;
        }
        let Some(setting) = line.strip_prefix("# ") else {
            continue;
        };
        let Some((key, _)) = setting.split_once(" = ") else {
            continue;
        };
        if !key.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
            continue;
        }
        // Prose that happens to hold " = " doesn't parse, and is skipped.
        if let Some(value) = toml::from_str::<toml::Table>(setting)
            .ok()
            .and_then(|t| t.get(key).cloned())
        {
            found.insert(format!("{table}.{key}"), json(&value));
        }
    }
    found
}

/// The settings `text` writes. Tables of tables (`[keys.aliases]`) aren't
/// settings the page shows, so they're left out.
pub fn values(text: &str) -> Result<Map<String, Value>, String> {
    let file: toml::Table = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    let mut found = Map::new();
    for (name, table) in &file {
        let Some(table) = table.as_table() else {
            continue;
        };
        for (key, value) in table.iter().filter(|(_, v)| !v.is_table()) {
            found.insert(format!("{name}.{key}"), json(value));
        }
    }
    Ok(found)
}

/// `text` with each of `changes` written in. A setting already there keeps
/// its place and its comment; a new one goes at the end of its table.
pub fn edit(text: &str, changes: &[(String, Value)]) -> Result<String, String> {
    let mut file: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| e.message().to_owned())?;
    for (setting, value) in changes {
        let (table, key) = setting
            .rsplit_once('.')
            .ok_or_else(|| format!("{setting:?} isn't table.key"))?;
        let new =
            toml_value(value).ok_or_else(|| format!("{setting}: {value} isn't a TOML value"))?;
        let table = file
            .entry(table)
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| format!("[{table}] isn't a table"))?;
        match table.get_mut(key).and_then(Item::as_value_mut) {
            Some(old) => {
                let decor = old.decor().clone();
                *old = new;
                *old.decor_mut() = decor;
            }
            None => {
                table.insert(key, Item::Value(new));
            }
        }
    }
    Ok(file.to_string())
}

fn json(value: &toml::Value) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn toml_value(value: &Value) -> Option<toml_edit::Value> {
    Some(match value {
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64()?.into(),
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(items) => {
            let items: Option<Vec<_>> = items.iter().map(toml_value).collect();
            toml_edit::Value::Array(items?.into_iter().collect::<Array>())
        }
        Value::Null | Value::Object(_) => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn defaults_come_from_the_commented_settings() {
        let text = "[keys]\n# Keys use positions = layout.\n# right = \"R\"  # Right click. Default: \"R\".\n\
                    # left = false  # Off.\n[hints]\n# offset = [0, 0]  # Move.\n# \";\" = \"c\"  # An alias.\n";
        let found = defaults(text);
        assert_eq!(found["keys.right"], json!("R"));
        assert_eq!(found["keys.left"], json!(false));
        assert_eq!(found["hints.offset"], json!([0, 0]));
        assert_eq!(found.len(), 3, "prose and aliases are skipped: {found:?}");
    }

    #[test]
    fn the_real_defaults_file_lists_every_setting() {
        let found = defaults(include_str!("../../config.default.toml"));
        assert_eq!(found["keys.alphabet"], json!("ehatincsulodypmgfxwbvqkzj"));
        assert_eq!(found["scan.refresh_ms"], json!(500));
        assert_eq!(found["messages.visible"], json!(true));
        assert!(found.len() >= 40, "{}", found.len());
    }

    #[test]
    fn values_leave_out_tables_of_tables() {
        let found = values("[keys]\npeek = \"W\"\n[keys.aliases]\n\";\" = \"c\"\n").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found["keys.peek"], json!("W"));
        assert!(values("[keys\n").is_err());
    }

    #[test]
    fn an_edit_keeps_comments_and_order() {
        let text =
            "# Mine.\n[keys]\npeek = \"W\"  # Hold to fade.\nhelp = \"/\"\n\n[hints]\nsize = 11\n";
        let changes = [
            ("keys.peek".to_owned(), json!("P")),
            ("hints.offset".to_owned(), json!([2, -1])),
            ("scan.refresh_ms".to_owned(), json!(0)),
        ];
        assert_eq!(
            edit(text, &changes).unwrap(),
            "# Mine.\n[keys]\npeek = \"P\"  # Hold to fade.\nhelp = \"/\"\n\n[hints]\nsize = 11\n\
             offset = [2, -1]\n\n[scan]\nrefresh_ms = 0\n"
        );
    }

    #[test]
    fn an_edit_refuses_what_toml_cant_hold() {
        assert!(edit("", &[("keys.peek".to_owned(), Value::Null)]).is_err());
        assert!(edit("", &[("peek".to_owned(), json!(1))]).is_err());
    }
}
