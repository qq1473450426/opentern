//! The skill inventory: Pine/built-in indicators and local scripts, with the
//! SKILL.md / manifest.json metadata the Agent reads. Skills supply data; they
//! never send an order.
//!
//! Only the equipped skills' plots are handed to the SAC state builder, so the
//! state stays bounded and every input has a name.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use opentern_ai::snapshot::ChartSnapshot;

#[allow(dead_code)]
pub const MAX_EQUIPPED: usize = 8;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub category: String,
    pub language: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub warmup_bars: usize,
    /// Only closed-bar values may be used (the default; scripts can lie).
    #[serde(default = "yes")]
    pub close_only: bool,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// The script on disk, for script skills.
    #[serde(default)]
    pub path: Option<PathBuf>,
}

fn yes() -> bool {
    true
}

impl Skill {
    pub fn from_builtin(meta: &'static opentern_series::study::Meta) -> Skill {
        Skill {
            id: format!("builtin:{}", meta.id),
            name: meta.name.to_string(),
            category: format!("{:?}", meta.category),
            language: "builtin".into(),
            version: "1".into(),
            description: format!("{} built-in indicator", meta.short),
            inputs: meta.inputs.iter().map(|i| i.id.to_string()).collect(),
            outputs: meta.plots.iter().map(|p| p.title.to_string()).collect(),
            warmup_bars: 0,
            close_only: true,
            permissions: Vec::new(),
            path: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Manifest {
    id: Option<String>,
    name: Option<String>,
    version: Option<String>,
    category: Option<String>,
    language: Option<String>,
    description: Option<String>,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
    #[serde(default)]
    warmup_bars: usize,
    #[serde(default)]
    close_only: Option<bool>,
    #[serde(default)]
    permissions: Vec<String>,
    script: Option<String>,
}

pub struct SkillRegistry {
    pub skills: Vec<Skill>,
}

impl SkillRegistry {
    pub fn load(scripts_dir: &Path) -> SkillRegistry {
        let mut skills: Vec<Skill> = opentern_series::builtins::all()
            .iter()
            .map(Skill::from_builtin)
            .collect();
        let root = scripts_dir.join("skills");
        scan_dir(&root, &mut skills, 0);
        // Also accept scripts directly under the scripts folder as skills.
        scan_dir(scripts_dir, &mut skills, 0);
        skills.sort_by_key(|s| s.name.to_lowercase());
        skills.dedup_by(|a, b| a.id == b.id);
        SkillRegistry { skills }
    }

    pub fn get(&self, id: &str) -> Option<&Skill> {
        self.skills.iter().find(|s| s.id == id)
    }

    /// The skill names for the equipped ids, in equip order.
    pub fn equipped_names(&self, equipped: &[String]) -> Vec<String> {
        equipped
            .iter()
            .filter_map(|id| self.get(id))
            .map(|s| s.name.to_lowercase())
            .collect()
    }
}

fn scan_dir(dir: &Path, out: &mut Vec<Skill>, depth: usize) {
    if depth > 2 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            scan_dir(&path, out, depth + 1);
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "SKILL.md" || name == "manifest.json" {
            if let Some(skill) = load_manifest(&path) {
                out.push(skill);
            }
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !matches!(ext, "pine" | "py" | "js" | "ts" | "lua") {
            continue;
        }
        // A manifest next to the script wins; otherwise a basic script skill.
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("skill");
        let side = path.with_file_name(format!("{stem}.skill.json"));
        if let Ok(json) = std::fs::read_to_string(&side)
            && let Ok(m) = serde_json::from_str::<Manifest>(&json)
            && let Some(mut skill) = from_manifest(&m, &path)
        {
            if skill.id.is_empty() {
                skill.id = format!("script:{stem}");
            }
            out.push(skill);
            continue;
        }
        out.push(Skill {
            id: format!("script:{stem}"),
            name: stem.replace(['_', '-'], " "),
            category: "script".into(),
            language: ext.into(),
            version: "1".into(),
            description: "Local script skill".into(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            warmup_bars: 0,
            close_only: true,
            permissions: Vec::new(),
            path: Some(path),
        });
    }
}

fn load_manifest(path: &Path) -> Option<Skill> {
    let name = path.file_name()?.to_str()?;
    if name == "manifest.json" {
        let text = std::fs::read_to_string(path).ok()?;
        let m: Manifest = serde_json::from_str(&text).ok()?;
        return from_manifest(&m, path);
    }
    // SKILL.md: frontmatter between --- lines, body is the description.
    let text = std::fs::read_to_string(path).ok()?;
    let mut m = Manifest::default();
    let mut body = String::new();
    let mut in_head = false;
    for line in text.lines() {
        let t = line.trim();
        if t == "---" {
            in_head = !in_head;
            continue;
        }
        if in_head {
            if let Some((k, v)) = t.split_once(':') {
                let v = v.trim().trim_matches('"').trim_matches('\'');
                match k.trim() {
                    "id" => m.id = Some(v.into()),
                    "name" => m.name = Some(v.into()),
                    "version" => m.version = Some(v.into()),
                    "category" => m.category = Some(v.into()),
                    "language" => m.language = Some(v.into()),
                    "description" => m.description = Some(v.into()),
                    "script" | "script_path" => m.script = Some(v.into()),
                    "close_only" => m.close_only = Some(v == "true"),
                    _ => {}
                }
            }
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    if m.description.is_none() {
        m.description = Some(body.trim().to_string());
    }
    if m.name.is_none() {
        m.name = Some(path.parent()?.file_name()?.to_str()?.to_string());
    }
    from_manifest(&m, path)
}

fn from_manifest(m: &Manifest, path: &Path) -> Option<Skill> {
    let name = m
        .name
        .clone()
        .or_else(|| path.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string()))?;
    let id =
        m.id.clone()
            .unwrap_or_else(|| format!("script:{}", name.to_lowercase().replace(' ', "-")));
    let script = m.script.as_ref().map(|s| path.with_file_name(s));
    Some(Skill {
        id,
        name,
        category: m.category.clone().unwrap_or_else(|| "script".into()),
        language: m.language.clone().unwrap_or_else(|| "pine".into()),
        version: m.version.clone().unwrap_or_else(|| "1".into()),
        description: m.description.clone().unwrap_or_default(),
        inputs: m.inputs.clone(),
        outputs: m.outputs.clone(),
        warmup_bars: m.warmup_bars,
        close_only: m.close_only.unwrap_or(true),
        permissions: m.permissions.clone(),
        path: script.or_else(|| Some(path.to_path_buf())),
    })
}

/// Keep only the equipped skills' indicators in the snapshot. With nothing
/// equipped the state falls back to every visible indicator, so a fresh
/// console can still trade.
pub fn filter_snapshot(mut snap: ChartSnapshot, registry: &SkillRegistry, equipped: &[String]) -> ChartSnapshot {
    if equipped.is_empty() {
        return snap;
    }
    let names = registry.equipped_names(equipped);
    if names.is_empty() {
        return snap;
    }
    snap.indicators.retain(|ind| {
        let n = ind.name.to_lowercase();
        names.iter().any(|want| want.contains(&n) || n.contains(want))
    });
    snap
}

/// Equip or unequip, refusing more than MAX_EQUIPPED. Returns whether it changed.
#[allow(dead_code)]
pub fn toggle_equipped(equipped: &mut Vec<String>, id: &str) -> bool {
    if let Some(i) = equipped.iter().position(|e| e == id) {
        equipped.remove(i);
        return true;
    }
    if equipped.len() >= MAX_EQUIPPED {
        return false;
    }
    equipped.push(id.to_string());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("opentern-skills-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_manifest_and_a_skill_md_become_skills() {
        let dir = temp_dir("manifest");
        std::fs::create_dir_all(dir.join("skills/trend")).unwrap();
        std::fs::write(
            dir.join("skills/trend/manifest.json"),
            r#"{"id":"trend-x","name":"Trend X","category":"trend","language":"pine",
               "outputs":["direction"],"warmup_bars":50}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("skills/trend/SKILL.md"),
            "---\nname: Doc Skill\ncategory: entry\nclose_only: true\n---\nExplain the entry.\n",
        )
        .unwrap();
        let reg = SkillRegistry::load(&dir);
        let x = reg.get("trend-x").expect("manifest skill");
        assert_eq!(x.name, "Trend X");
        assert_eq!(x.outputs, vec!["direction"]);
        assert_eq!(x.warmup_bars, 50);
        assert!(
            reg.skills
                .iter()
                .any(|s| s.name == "Doc Skill" && s.description.contains("entry"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn scripts_are_usable_without_a_manifest() {
        let dir = temp_dir("scripts");
        std::fs::write(dir.join("my_trend.pine"), "//@version=6\nindicator(\"m\")").unwrap();
        let reg = SkillRegistry::load(&dir);
        let s = reg.skills.iter().find(|s| s.name == "my trend").expect("script skill");
        assert_eq!(s.language, "pine");
        assert!(s.path.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn equipping_is_capped_and_snapshots_are_filtered() {
        let mut equipped = Vec::new();
        for i in 0..MAX_EQUIPPED + 1 {
            let id = format!("builtin:{i}");
            toggle_equipped(&mut equipped, &id);
        }
        assert_eq!(equipped.len(), MAX_EQUIPPED);
        assert!(toggle_equipped(&mut equipped, "builtin:0"));
        assert_eq!(equipped.len(), MAX_EQUIPPED - 1);
        let _ = equipped;
    }

    #[test]
    fn filter_keeps_only_equipped_indicators() {
        let reg = SkillRegistry {
            skills: vec![Skill {
                id: "builtin:rsi".into(),
                name: "RSI".into(),
                category: "oscillator".into(),
                language: "builtin".into(),
                version: "1".into(),
                description: String::new(),
                inputs: Vec::new(),
                outputs: Vec::new(),
                warmup_bars: 0,
                close_only: true,
                permissions: Vec::new(),
                path: None,
            }],
        };
        let snap = ChartSnapshot {
            indicators: vec![
                opentern_ai::snapshot::IndicatorSnapshot {
                    study_id: 1,
                    name: "RSI".into(),
                    plots: Vec::new(),
                },
                opentern_ai::snapshot::IndicatorSnapshot {
                    study_id: 2,
                    name: "EMA".into(),
                    plots: Vec::new(),
                },
            ],
            ..Default::default()
        };
        let filtered = filter_snapshot(snap, &reg, &["builtin:rsi".into()]);
        assert_eq!(filtered.indicators.len(), 1);
        assert_eq!(filtered.indicators[0].name, "RSI");
    }
}
