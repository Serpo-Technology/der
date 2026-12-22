//! Portable, IO-free repository settings. Discovery confers no install authority.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use url::Url;

pub const MAX_INDEX_BYTES: usize = 1 << 20;
pub const MAX_REPOSITORIES: usize = 16;

fn checked(url: Url) -> Result<Url, String> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("Use an HTTP or HTTPS URL without credentials or a fragment".into());
    }
    Ok(url)
}

/// Bare hosts default to HTTPS, except the loopback development server.
pub fn normalize_registry_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > 1024
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || raw.starts_with('/')
    {
        return Err("Enter a registry index URL".into());
    }
    let bare = !raw.contains("://");
    let address = if bare {
        format!("https://{raw}")
    } else {
        raw.to_string()
    };
    let mut url = checked(Url::parse(&address).map_err(|_| "Invalid registry URL")?)?;
    if bare && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) {
        url.set_scheme("http")
            .map_err(|_| "Invalid registry scheme")?;
    }
    if url.path().ends_with('/') {
        url.set_path(&format!("{}index.json", url.path()));
    }
    Ok(url.into())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Repositories {
    // Keep the old single registry field for both migration and older clients.
    pub url: Option<String>,
    #[serde(default)]
    pub urls: Vec<String>,
}

impl Repositories {
    pub fn load(value: Value) -> Result<Self, String> {
        let raw: Self = serde_json::from_value(value).map_err(|_| "Invalid registry settings")?;
        let mut list = Self::default();
        for url in &raw.urls {
            list.edit("add", url, None)?;
        }
        if let Some(url) = raw.url.filter(|url| !url.trim().is_empty()) {
            list.edit("add", &url, None)?;
        } else {
            list.url = list.urls.first().cloned();
        }
        Ok(list)
    }

    /// All edits are atomic. Removing the active source selects the next one.
    pub fn edit(&mut self, action: &str, raw: &str, previous: Option<&str>) -> Result<(), String> {
        let url = normalize_registry_url(raw)?;
        let pos = |s: &str| {
            self.urls
                .iter()
                .position(|x| x == s)
                .ok_or("Repository not found")
        };
        match action {
            "add" | "select" => {
                if !self.urls.contains(&url) {
                    if action == "select" {
                        return Err("Repository not found".into());
                    }
                    if self.urls.len() >= MAX_REPOSITORIES {
                        return Err("Repository limit reached".into());
                    }
                    self.urls.push(url.clone());
                }
                self.url = Some(url);
            }
            "replace" => {
                let old = normalize_registry_url(previous.ok_or("Missing previous URL")?)?;
                let i = pos(&old)?;
                if old != url && self.urls.contains(&url) {
                    return Err("Repository already saved".into());
                }
                self.urls[i] = url.clone();
                if self.url.as_ref() == Some(&old) {
                    self.url = Some(url);
                }
            }
            "remove" => {
                let i = pos(&url)?;
                self.urls.remove(i);
                if self.url.as_ref() == Some(&url) {
                    self.url = self.urls.get(i).or(self.urls.first()).cloned();
                }
            }
            _ => return Err("Unknown repository action".into()),
        }
        Ok(())
    }
}

pub fn parse_registry_index(index_url: &str, body: &str) -> Result<Value, String> {
    if body.len() > MAX_INDEX_BYTES {
        return Err("Registry index is too large".into());
    }
    let mut value: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid index JSON: {e}"))?;
    if value["formatVersion"].as_u64() != Some(1) {
        return Err("Unsupported index version".into());
    }
    let base = checked(Url::parse(index_url).map_err(|_| "Invalid index URL")?)?;
    let parts = value["parts"].as_array_mut().ok_or("Missing parts array")?;
    for part in parts.iter_mut() {
        let relative = part["bundleUrl"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("Missing bundleUrl")?;
        let absolute = checked(base.join(relative).map_err(|_| "Invalid bundle URL")?)?;
        part["bundleUrl"] = json!(absolute.as_str());
    }
    Ok(json!({"formatVersion":1,"parts":parts}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migrates_and_round_trips() {
        let mut list = Repositories::load(json!({"url":" a.example/ "})).unwrap();
        list.edit("add", "https://A.EXAMPLE/index.json", None)
            .unwrap();
        list.edit("add", "b.example/", None).unwrap();
        assert_eq!(
            list.urls,
            [
                "https://a.example/index.json",
                "https://b.example/index.json"
            ]
        );
        list.edit("select", "a.example/", None).unwrap();
        list.edit("replace", "c.test/", Some("a.example/")).unwrap();
        assert_eq!(list, Repositories::load(json!(list)).unwrap());
        list.edit("remove", "c.test/", None).unwrap();
        assert_eq!(list.url.as_deref(), Some("https://b.example/index.json"));
        list.edit("remove", "b.example/", None).unwrap();
        assert_eq!(list, Repositories::default());
    }
    #[test]
    fn bad_edits_do_not_change_the_list() {
        let mut list = Repositories::default();
        for url in ["a.test", "b.test"] {
            list.edit("add", url, None).unwrap();
        }
        let before = list.clone();
        for s in [
            "file:///etc",
            "http://user:pass@registry.test/x",
            "",
            "ftp://host",
            "bad host",
            "https://a.test/#frag",
        ] {
            assert!(list.edit("add", s, None).is_err());
        }
        assert!(list.edit("replace", "b.test", Some("a.test")).is_err());
        assert!(list.edit("select", "missing.test", None).is_err());
        assert_eq!(list, before);
        assert_eq!(
            normalize_registry_url("localhost:8940/index.json").unwrap(),
            "http://localhost:8940/index.json"
        );
    }
    #[test]
    fn enforces_limits_and_preserves_unrelated_selection() {
        let mut list = Repositories::default();
        for n in 0..MAX_REPOSITORIES {
            list.edit("add", &format!("repo{n}.test"), None).unwrap();
        }
        let selected = list.url.clone();
        assert!(list.edit("add", "another.test", None).is_err());
        list.edit("replace", "edited.test", Some("repo0.test"))
            .unwrap();
        list.edit("remove", "edited.test", None).unwrap();
        assert_eq!(selected, list.url);
        let base = "https://catalog.test/index.json";
        assert!(parse_registry_index(base, "{").is_err());
        assert!(parse_registry_index(base, &" ".repeat(MAX_INDEX_BYTES + 1)).is_err());
    }
    #[test]
    fn resolves_real_index_and_rejects_invalid_bundles() {
        let base = "https://example.org/dist/index.json";
        let doc = parse_registry_index(base, include_str!("../../../../fragments/dist/index.json"))
            .unwrap();
        assert!(doc["parts"][0]["bundleUrl"]
            .as_str()
            .unwrap()
            .starts_with("https://example.org/dist/"));
        for bad in [
            json!({"formatVersion":1}),
            json!({"formatVersion":2,"parts":[]}),
            json!({"formatVersion":1,"parts":[{"bundleUrl":"file:///etc"}]}),
        ] {
            assert!(parse_registry_index(base, &bad.to_string()).is_err());
        }
    }
}
