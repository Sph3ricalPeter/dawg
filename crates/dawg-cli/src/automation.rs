//! Automation as an agent reads and writes it: times in seconds on the
//! timeline and values in the control's real units, converted through the
//! engine's table of controls.

use dawg_core::automation::{control_table, ControlInfo, ControlTable};
use dawg_core::device::FieldInfo;
use dawg_core::fx::{Scale, Unit};
use dawg_core::{AutoClip, AutoShape, Command, Project, Target};
use serde_json::{json, Value};

/// `apply`'s commands, with [`docs`]' form of `add_automation` and
/// `set_automation` turned into the engine's.
pub fn commands(list: &Value, p: &Project) -> Result<Vec<Command>, String> {
    let list = list.as_array().ok_or("commands must be a list")?;
    let mut out: Vec<Command> = Vec::with_capacity(list.len());
    // The project as it is by then, worked out only for a command that
    // needs what an earlier one did.
    let mut then: Option<Project> = None;
    let mut done = 0;
    for (i, c) in list.iter().enumerate() {
        let at = |e: String| format!("commands[{i}]: {e}");
        let kind = c.get("type").and_then(Value::as_str).unwrap_or_default();
        let c = match kind {
            "add_automation" | "set_automation" => {
                let earlier = list[done..i].iter().any(|c| {
                    let kind = c.get("type").and_then(Value::as_str);
                    kind.is_some_and(|k| k.contains("automation"))
                });
                let mut r = convert(kind, c, then.as_ref().unwrap_or(p));
                if earlier || (r.is_err() && done < i) {
                    let mut next = then.take().unwrap_or_else(|| p.clone());
                    for (k, c) in out.iter().enumerate().skip(done) {
                        next = c.apply(&next).map_err(|e| format!("commands[{k}]: {e}"))?;
                    }
                    done = i;
                    r = convert(kind, c, &next);
                    then = Some(next);
                }
                r.map_err(at)?
            }
            _ => c.clone(),
        };
        out.push(serde_json::from_value(c).map_err(|e| at(e.to_string()))?);
    }
    Ok(out)
}

fn convert(kind: &str, c: &Value, p: &Project) -> Result<Value, String> {
    if kind == "set_automation" {
        let id = c.get("clip").and_then(Value::as_u64);
        let id = id.ok_or("clip is required")?;
        let clip = p
            .automation_clips()
            .map(|(_, c)| c)
            .find(|c| c.id == id)
            .ok_or(format!("no automation clip {id}"))?;
        let points = points(c.get("points"), p, clip.target)?.ok_or("points is required")?;
        // Frame 0 of the curve; the clip shows it from `offset` on.
        let zero = clip.start as i64 - clip.offset as i64;
        return Ok(json!({ "type": kind, "clip": id, "points": placed(points, zero)? }));
    }
    let target: Target =
        serde_json::from_value(c.get("target").cloned().ok_or("target is required")?)
            .map_err(|e| format!("target: {e}"))?;
    if c.get("start").is_some() || c.get("length").is_some() {
        return Err("give from and to in seconds, not start and length".into());
    }
    let points = points(c.get("points"), p, target)?;
    let edge = |k: &str| match c.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(v) if v >= 0.0 => Ok(Some(at_frame(v, p))),
            _ => Err(format!("{k} must be seconds on the timeline")),
        },
    };
    let times = || points.iter().flatten().map(|(t, _)| *t);
    let from = edge("from")?.or(times().min());
    let to = edge("to")?.or(times().max());
    let (Some(from), Some(to)) = (from, to) else {
        return Err("give from and to, or points".into());
    };
    if to <= from {
        return Err("to must be after from; a single point needs both".into());
    }
    let mut out = json!({
        "type": kind,
        "target": target,
        "start": from,
        "length": to - from,
        "lane": c.get("lane"),
    });
    if let Some(points) = points {
        out["points"] = placed(points, from)?;
    }
    Ok(out)
}

fn at_frame(seconds: f64, p: &Project) -> i64 {
    (seconds * p.sample_rate as f64).round() as i64
}

/// Points as (timeline frame, the rest of an engine point).
type Points = Vec<(i64, Value)>;

/// Points given as `{time, value, tension?, shape?, steps?}`.
fn points(v: Option<&Value>, p: &Project, target: Target) -> Result<Option<Points>, String> {
    let info = p.control(target).map_err(|e| e.to_string())?;
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let list = v.as_array().filter(|l| !l.is_empty());
    let list = list.ok_or("points must be a list of {time, value}")?;
    let mut out = Points::with_capacity(list.len());
    for x in list {
        let time = x.get("time").and_then(Value::as_f64);
        let time = time.ok_or("each point needs a time, in seconds on the timeline")?;
        let value = x.get("value").ok_or("each point needs a value")?;
        let mut point = x.clone();
        if let Some(o) = point.as_object_mut() {
            o.remove("time");
        }
        point["value"] = json!(travel(&info, value)?);
        out.push((at_frame(time, p), point));
    }
    Ok(Some(out))
}

/// The points counted from timeline frame `zero`, as the engine has them.
fn placed(points: Points, zero: i64) -> Result<Value, String> {
    let mut out = Vec::with_capacity(points.len());
    for (t, mut point) in points {
        if t < zero {
            return Err("a point is before the clip's start: start the clip earlier".into());
        }
        point["at"] = json!(t - zero);
        out.push(point);
    }
    Ok(json!(out))
}

/// Where a value in real units is on the control's travel.
fn travel(info: &FieldInfo, v: &Value) -> Result<f64, String> {
    let real = match info.unit {
        Unit::Flag => v
            .as_bool()
            .map(|on| if on { 1.0 } else { 0.0 })
            .ok_or(format!("{} is true or false", info.name))?,
        Unit::Choice(all) => {
            let said = v.to_string();
            all.iter()
                .position(|c| c.json == said || v.as_str().is_some_and(|v| v == c.name))
                .ok_or_else(|| {
                    let all: Vec<&str> = all.iter().map(|c| c.json).collect();
                    format!("{} is one of {}", info.name, all.join(", "))
                })? as f32
        }
        _ => v.as_f64().ok_or(format!("{} is a number", info.name))? as f32,
    };
    Ok(info.travel(real))
}

/// The value at `t` of the travel, as [`travel`] takes it.
fn real(info: &FieldInfo, t: f64) -> Value {
    let v = info.value(t);
    match info.unit {
        Unit::Flag => json!(v != 0.0),
        Unit::Choice(all) => all
            .get(v as usize)
            .and_then(|c| serde_json::from_str(c.json).ok())
            .unwrap_or_default(),
        // As many digits as a value is worth.
        _ => json!((v as f64 * 1e4).round() / 1e4),
    }
}

/// The automation lanes as an agent reads them.
pub fn lanes(p: &Project) -> Value {
    let lanes = p.lanes_in_order().into_iter().map(|l| {
        json!({
            "id": l.id,
            "name": l.name,
            "on": l.on,
            "under": l.under,
            "clips": l.clips.iter().filter_map(|c| clip(c, p)).collect::<Vec<_>>(),
        })
    });
    Value::Array(lanes.collect())
}

fn clip(c: &AutoClip, p: &Project) -> Option<Value> {
    let info = p.control(c.target).ok()?;
    let control = ControlInfo::from(info);
    let rate = p.sample_rate as f64;
    let seconds = |frames: i64| (frames as f64 / rate * 1e6).round() / 1e6;
    let zero = c.start as i64 - c.offset as i64;
    let points = c.points.iter().map(|x| {
        let mut v = json!({
            "time": seconds(zero + x.at as i64),
            "value": real(&info, x.value),
        });
        if x.tension != 0.0 {
            v["tension"] = json!(x.tension);
        }
        if x.shape != AutoShape::Curve {
            v["shape"] = json!(x.shape);
        }
        if x.shape == AutoShape::Stairs {
            v["steps"] = json!(x.steps);
        }
        v
    });
    Some(json!({
        "id": c.id,
        "target": c.target,
        "name": p.target_label(c.target),
        "unit": control.unit,
        "start": c.start,
        "length": c.length,
        "startSeconds": seconds(c.start as i64),
        "lengthSeconds": seconds(c.length as i64),
        "points": points.collect::<Vec<_>>(),
    }))
}

/// The controls an edit set though automation decides what they play.
pub fn warnings(was: &Project, now: &Project) -> Vec<String> {
    let mut targets: Vec<Target> = now.automation_clips().map(|(_, c)| c.target).collect();
    targets.sort_unstable();
    targets.dedup();
    let mut out = Vec::new();
    for t in targets {
        let set = matches!((was.own_travel(t), now.own_travel(t)), (Some(a), Some(b)) if a != b);
        let clips: Vec<&AutoClip> = now.automation_of(t).collect();
        // Automated in the same edit: the agent knows.
        if !set || clips.is_empty() || was.automation_of(t).next().is_none() {
            continue;
        }
        let first = clips.iter().map(|c| c.start).min().unwrap_or(0);
        let ids: Vec<String> = clips.iter().map(|c| c.id.to_string()).collect();
        out.push(format!(
            "{} is automated by clip {}, so the value you set is {}. To change what plays, use set_automation, or delete_automation to go back to the set value.",
            now.target_label(t).unwrap_or_default(),
            ids.join(", "),
            if first == 0 {
                "not heard".to_string()
            } else {
                format!("only heard before {:.3} s", first as f64 / now.sample_rate as f64)
            },
        ));
    }
    out
}

/// How to automate, and what can be, from the engine's table.
pub fn docs() -> String {
    docs_of(&control_table())
}

fn docs_of(t: &ControlTable) -> String {
    let mut kinds = Vec::new();
    let mut fixed = Vec::new();
    for k in &t.devices {
        let kind = json!(k.kind);
        let kind = kind.as_str().unwrap_or_default();
        let (can, cannot): (Vec<_>, Vec<_>) = k.controls.iter().partition(|c| c.automatable);
        let keys = |l: &[&ControlInfo]| -> String {
            let l: Vec<&str> = l.iter().map(|c| c.key).collect();
            l.join(", ")
        };
        if !can.is_empty() {
            kinds.push(format!("{kind}: {}", keys(&can)));
        }
        if !cannot.is_empty() {
            fixed.push(format!("{kind} {}", keys(&cannot)));
        }
    }
    let log: Vec<&str> = t
        .devices
        .iter()
        .flat_map(|k| &k.controls)
        .filter(|c| c.automatable && c.scale == Scale::Log)
        .map(|c| c.key)
        .collect();
    let mut log = log;
    log.sort_unstable();
    log.dedup();
    format!(
        "\
Automation: clips on lanes that move a control over time. While one plays the control follows it; after it, the control stays at its last value; before the first, it has its own value. Where clips on one control overlap, the one that started last wins.
- add_automation {{target, points: [{{time, value, tension?, shape?, steps?}}], from?, to?, lane?}}: time, from and to are SECONDS on the timeline, value is in the control's own units (Hz, dB, ms, true/false, a choice as its params have it). from and to default to the first and last point; with no points the clip is flat at the control's value and needs both. One call sweeps a filter: {{\"type\": \"add_automation\", \"target\": {{\"type\": \"device_param\", \"device\": 5, \"param\": \"cutoffHz\"}}, \"points\": [{{\"time\": 12, \"value\": 200}}, {{\"time\": 16, \"value\": 8000}}]}}. A bar is 240 / bpm seconds.
- set_automation {{clip, points}}: the clip's whole new curve, same points
  target: {{type: \"device_param\", device, param}}, {{type: \"device_on\", device}} (true or false), {{type: \"volume\", channel}} ({}..{} dB; channel 0 is the master), {{type: \"pan\", channel}} ({}..{}), {{type: \"send\", from, to}} ({}..{} dB). Mute, solo, tempo, EQ bands and clips' own settings can't be automated.
  param, by device kind: {}. Not automatable: {}.
  shape is how it gets to the next point: \"curve\" (default; tension -1..1 bends it, above 0 starts slow, 0 is straight), \"s\" (eases out and in), \"hold\" (stays, then jumps), \"stairs\" (steps: 2..32). Straight is even to the ear: {} move by equal ratios, levels like a fader.
- set_automation_target {{clip, target}}, delete_automation {{clip}}, duplicate_automation {{clip}} (to just after itself, a curve of its own); in FRAMES, as for clips: move_automation {{clip, start, lane?}}, trim_automation {{clip, start, length}} (the curve stays put in time), split_automation {{clip, at}}
- add_automation_lane {{under?, name?}} (under a track, or the bottom), set_automation_lane {{lane, name?, on?}} (off: its clips do nothing), move_automation_lane {{lane, under?}}, delete_automation_lane {{lane}} (and its clips). You rarely need these: add_automation finds or makes a lane under the control's track.",
        t.volume.min,
        t.volume.max,
        t.pan.min,
        t.pan.max,
        t.send.min,
        t.send.max,
        kinds.join("; "),
        fixed.join("; "),
        log.join(", "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docs_list_every_control_from_the_table() {
        let doc = docs();
        assert!(doc.contains("filter: type, cutoffHz, q, slope"), "{doc}");
        assert!(doc.contains("(-96..12 dB; channel 0"));
        assert!(doc.contains("(-96..6 dB)"));
        for k in control_table().devices {
            for c in k.controls {
                assert!(doc.contains(c.key), "{}", c.key);
            }
        }
        let fixed = doc.split("Not automatable: ").nth(1).unwrap();
        let fixed = fixed.split(".\n").next().unwrap();
        assert_eq!(fixed, "limiter lookaheadMs; delay sync, beats, timeMs");
    }
}
