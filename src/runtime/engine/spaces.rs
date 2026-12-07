//! `ctl space …` / `ctl move`: edits the `spaces` field of the rail blob the
//! GUIs own (`daemon/fsbridge.rs` SubsLoad/SubsSave) and broadcasts it like a
//! GUI save would. Every other key in the blob is carried through untouched.

use serde_json::{json, Value};

use seance_core::protocol::GuiEvent;
use seance_core::spaces::Spaces;

use super::helpers::atomic_write_bytes;
use super::Engine;

impl Engine {
    pub(super) fn space_op(
        &mut self,
        action: &str,
        args: &[String],
        scope: Option<&str>,
    ) -> Result<Value, String> {
        let path = crate::daemon::fsbridge::subs_path();
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
        let mut root: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("rail arrangement unreadable ({}): {e}", path.display()))?;
        if !root.is_object() {
            return Err(format!(
                "rail arrangement is not an object ({})",
                path.display()
            ));
        }
        let mut spaces: Spaces = match root.get("spaces") {
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("spaces: {e}"))?,
            None => Spaces::default(),
        };
        let circles: Vec<(String, String)> = self
            .known_workspace_slugs()
            .into_iter()
            .map(|s| {
                let label = self.workspace_label(&s);
                (s, label)
            })
            .collect();
        let mut changed = spaces.reconcile(&circles, None);
        // Only these two take a place; other actions keep every word (a space can be "Ship --last").
        let (args, mut place) = match action {
            "move" | "reorder" => take_place(args)?,
            _ => (args.to_vec(), None),
        };
        let args = &args[..];
        let mut circle_order: Option<(String, String)> = None;
        let space = |spaces: &Spaces, key: &str| {
            spaces
                .resolve(key)
                .ok_or_else(|| format!("no space '{key}' (ambiguous or missing)"))
        };
        let arg = |i: usize, what: &str| {
            args.get(i)
                .cloned()
                .ok_or_else(|| format!("space {action}: expected {what}"))
        };

        let out = match action {
            "list" | "ls" => {
                let ordered = self.rail_order(&circles);
                let rows: Vec<Value> = spaces
                    .list
                    .iter()
                    .map(|s| {
                        let members: Vec<Value> = spaces
                            .circles_in(&s.id, &ordered)
                            .into_iter()
                            .map(|c| json!({"workspace": c, "label": self.workspace_label(&c)}))
                            .collect();
                        json!({
                            "id": s.id,
                            "name": s.name,
                            "default": spaces.default_id() == s.id,
                            "circles": members,
                        })
                    })
                    .collect();
                json!({"spaces": rows})
            }
            "new" | "create" => {
                let name = args.join(" ");
                if name.trim().is_empty() {
                    return Err("space new: expected NAME".into());
                }
                let id = spaces.create(&name);
                changed = true;
                json!({"created": id})
            }
            "rename" => {
                let id = space(&spaces, &arg(0, "SPACE NAME")?)?;
                let name = args[1..].join(" ");
                changed |= spaces.rename(&id, &name);
                json!({"space": id, "name": name.trim()})
            }
            "rm" | "delete" => {
                let id = space(&spaces, &arg(0, "SPACE")?)?;
                if !spaces.delete(&id) {
                    return Err(format!("'{id}' is the default space; it can't be deleted"));
                }
                changed = true;
                json!({"deleted": id, "circles_to": spaces.default_id()})
            }
            "default" => {
                let id = space(&spaces, &arg(0, "SPACE")?)?;
                changed |= spaces.set_default(&id);
                json!({"default": id})
            }
            "move" => {
                // `move SPACE` moves the caller's own circle.
                let (circle, target) = match args.len() {
                    0 => return Err("move: expected [CIRCLE] SPACE".into()),
                    1 => (
                        scope
                            .map(str::to_string)
                            .ok_or("move: expected CIRCLE SPACE outside a pane")?,
                        args[0].clone(),
                    ),
                    _ => (args[0].clone(), args[1..].join(" ")),
                };
                let slug = self
                    .resolve_workspace(&circle)
                    .ok_or_else(|| format!("no circle '{circle}'"))?;
                let id = space(&spaces, &target)?;
                // Checked before anything moves, so a bad --before changes nothing.
                let before = match place.take() {
                    None => None,
                    Some(Place::Last) => Some(String::new()),
                    Some(Place::Before(other)) => {
                        let o = self
                            .resolve_workspace(&other)
                            .ok_or_else(|| format!("no circle '{other}'"))?;
                        if o == slug || spaces.space_of(&o) != id {
                            return Err(format!(
                                "--before: '{other}' isn't another circle in '{id}'"
                            ));
                        }
                        Some(o)
                    }
                };
                changed |= spaces.move_circle(&slug, &id);
                let out = json!({"workspace": slug, "space": id});
                // The rail's own drag writes this order (GuiRequest::ReorderWorkspace).
                // "" sorts last, since no circle has that slug.
                circle_order = before.map(|b| (slug, b));
                out
            }
            "reorder" => {
                let id = space(&spaces, &arg(0, "SPACE")?)?;
                let before = match place.take() {
                    Some(Place::Last) => None,
                    Some(Place::Before(other)) => Some(space(&spaces, &other)?),
                    None => return Err("space reorder: expected --before SPACE2 or --last".into()),
                };
                changed |= spaces.reorder(&id, before.as_deref());
                json!({"space": id, "before": before})
            }
            other => {
                return Err(format!(
                    "space: unknown action '{other}' (list|new|rename|rm|default|move|reorder)"
                ))
            }
        };

        if changed {
            root["spaces"] = serde_json::to_value(&spaces).map_err(|e| e.to_string())?;
            let body = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
            atomic_write_bytes(&path, body.as_bytes()).map_err(|e| format!("rail save: {e}"))?;
            self.broadcast(GuiEvent::RailPrefs { json: body });
        }
        if let Some((moved, before)) = circle_order {
            self.reorder_workspace(&moved, &before);
            self.persist();
            self.push_state_to_all();
        }
        Ok(out)
    }

    /// Circles in rail order, as every window shows them: the dragged order
    /// (`workspace_order`) first, then the rest by slug.
    fn rail_order(&self, circles: &[(String, String)]) -> Vec<String> {
        let mut out: Vec<String> = circles.iter().map(|(s, _)| s.clone()).collect();
        out.sort_by_key(|ws| {
            let at = self.workspace_order.iter().position(|w| w == ws);
            (at.unwrap_or(usize::MAX), ws.to_lowercase())
        });
        out
    }
}

/// Where `--before X` / `--last` puts a circle (`move`) or a space (`reorder`).
enum Place {
    Before(String),
    Last,
}

/// Takes `--before X` / `--last` out of the args; the rest keep their order.
fn take_place(args: &[String]) -> Result<(Vec<String>, Option<Place>), String> {
    let mut rest = Vec::new();
    let mut place = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let p = match a.as_str() {
            "--last" => Place::Last,
            "--before" => Place::Before(it.next().cloned().ok_or("--before: expected a name")?),
            _ => {
                rest.push(a.clone());
                continue;
            }
        };
        if place.replace(p).is_some() {
            return Err("give one of --before or --last".into());
        }
    }
    Ok((rest, place))
}
