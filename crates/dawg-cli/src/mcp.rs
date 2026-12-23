//! The MCP server: JSON-RPC 2.0 over stdin/stdout, one message per line.
//! It holds one session (an audio file or a project) that the agent opens,
//! edits with the same commands the app uses, listens to through numbers
//! (analysis) and pictures (waveforms), and saves. Each `apply` is one undo
//! step named "AI: ...", so the edit history says what the agent did.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use dawg_core::session::Session;
use serde_json::{json, Value};

use crate::tools::{self, text, Ctx, Take, Tools};
use crate::{backup_dir, pipe};

const PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "\
dawg is a DAW for quick sound design. When the dawg window is open, the \
tools work on its session and the user watches each edit land (get_project \
says attached: true, and get_selection tells you what \"this\" means); \
otherwise open a WAV/MP3 (a scratch session that edits the file) or a .dawg \
project, or start a new project and import files. get_project shows tracks \
and clips by stable id; positions and lengths are frames at the session's \
sample rate (`rate`). Edit with apply, a list of commands that land as one \
undo step named after your label. Check your work with analyze (peak, \
loudness, onsets, brightness) and render_image (a waveform picture) before \
saving. Nothing touches disk until save_original, save_project or export; \
writing over an existing file keeps a backup.";

/// Serves until stdin closes.
pub fn serve() -> Result<(), String> {
    let mut server = Server::new(true);
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle(&line) {
            writeln!(out, "{reply}").map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub struct Server {
    /// The headless session, while the app isn't open.
    session: Option<Session>,
    take: Option<Take>,
    /// Look for the open app before each call.
    attach: bool,
    backups: PathBuf,
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

impl Server {
    pub fn new(attach: bool) -> Server {
        Server {
            session: None,
            take: None,
            attach,
            backups: backup_dir(),
        }
    }

    /// One incoming line; the reply, unless it was a notification.
    pub fn handle(&mut self, line: &str) -> Option<Value> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return Some(rpc_error(Value::Null, -32700, &e.to_string())),
        };
        let id = msg.get("id").cloned()?;
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => {
                let asked = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let version = PROTOCOLS
                    .iter()
                    .find(|v| **v == asked)
                    .unwrap_or(&PROTOCOLS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "dawg", "version": dawg_core::VERSION },
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({ "tools": tools::list() }),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let app = if self.attach {
                    pipe::call_app(name, &args)
                } else {
                    None
                };
                let r = app.unwrap_or_else(|| {
                    Tools {
                        slot: &mut self.session,
                        take: &mut self.take,
                        ctx: Ctx {
                            backups: &self.backups,
                            attached: false,
                            selection: None,
                        },
                    }
                    .call(name, &args)
                });
                result(r)
            }
            _ => return Some(rpc_error(id, -32601, &format!("no method {method}"))),
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }
}

/// A tool's outcome as an MCP `tools/call` result.
pub fn result(r: Result<Vec<Value>, String>) -> Value {
    match r {
        Ok(content) => json!({ "content": content, "isError": false }),
        Err(e) => json!({ "content": [text(&e)], "isError": true }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::base64;

    fn call(s: &mut Server, id: u64, method: &str, params: Value) -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        s.handle(&line.to_string()).expect("a reply")
    }

    fn tool(s: &mut Server, name: &str, args: Value) -> Value {
        call(
            s,
            9,
            "tools/call",
            json!({ "name": name, "arguments": args }),
        )["result"]
            .clone()
    }

    /// A short stereo WAV of integer-made noise bursts.
    fn wav(dir: &std::path::Path, name: &str) -> PathBuf {
        let rate = 48_000u32;
        let frames = rate as usize / 2;
        let mut data = Vec::new();
        let mut x: u32 = 1;
        for i in 0..frames {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let on = (i / 4800) % 2 == 0;
            let v = if on { ((x >> 16) as i16) / 4 } else { 0 };
            for _ in 0..2 {
                data.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        let p = dir.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dawg-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn base64_matches_the_rfc() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn handshake_and_tools() {
        let mut s = Server::new(false);
        let r = call(
            &mut s,
            1,
            "initialize",
            json!({ "protocolVersion": "2025-03-26" }),
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert!(s
            .handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none());
        let r = call(&mut s, 2, "tools/list", json!({}));
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"apply") && names.contains(&"render_image"));
        assert_eq!(call(&mut s, 3, "nope", json!({}))["error"]["code"], -32601);
        assert_eq!(tool(&mut s, "get_project", json!({}))["isError"], true);
    }

    #[test]
    fn an_agent_builds_checks_and_exports_a_project() {
        let dir = tmp("agent");
        let a = wav(&dir, "hit.wav");
        let mut s = Server::new(false);
        tool(&mut s, "new_project", json!({}));
        let r = tool(&mut s, "import_files", json!({ "paths": [a, a] }));
        assert_eq!(r["isError"], false, "{r}");
        let st = s.session.as_ref().unwrap().state();
        assert_eq!(st.tracks.len(), 2);
        let (t2, clip) = (st.tracks[1].id, st.tracks[1].clips[0].id);

        let r = tool(
            &mut s,
            "apply",
            json!({
                "label": "push second hit later",
                "commands": [
                    { "type": "move_clip", "clip": clip, "track": t2, "start": 24_000 },
                    { "type": "set_track_mix", "track": t2, "gain_db": -6.0 }
                ]
            }),
        );
        assert_eq!(r["isError"], false, "{r}");
        let st = s.session.as_ref().unwrap().state();
        assert_eq!(
            st.history.last().unwrap().label,
            "AI: push second hit later"
        );
        assert_eq!(st.end, 48_000);

        // A bad command leaves the session as it was.
        let r = tool(
            &mut s,
            "apply",
            json!({ "label": "x", "commands": [{ "type": "delete_clip", "clip": 999 }] }),
        );
        assert_eq!(r["isError"], true);
        assert_eq!(s.session.as_ref().unwrap().state().history.len(), 2);

        let r = tool(&mut s, "analyze", json!({ "track": t2 }));
        let x: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(x["peakDb"].as_f64().unwrap() < 0.0);
        assert!((x["seconds"].as_f64().unwrap() - 0.5).abs() < 1e-6);

        let r = tool(&mut s, "render_image", json!({ "width": 200 }));
        assert_eq!(r["content"][0]["mimeType"], "image/png");
        assert!(r["content"][0]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo"));

        let out = dir.join("mix.wav");
        let r = tool(&mut s, "export", json!({ "path": out, "bits": 16 }));
        assert_eq!(r["isError"], false, "{r}");
        let first = std::fs::read(&out).unwrap();
        // An existing file is only replaced when asked, and keeps a backup.
        s.backups = dir.join("backups");
        assert_eq!(
            tool(&mut s, "export", json!({ "path": out }))["isError"],
            true
        );
        let r = tool(
            &mut s,
            "export",
            json!({ "path": out, "overwrite": true, "bits": 24 }),
        );
        assert_eq!(r["isError"], false, "{r}");
        assert_ne!(std::fs::read(&out).unwrap(), first);
        assert!(std::fs::read_dir(dir.join("backups")).unwrap().count() > 0);

        let project = dir.join("song.dawg");
        assert_eq!(tool(&mut s, "save_project", json!({}))["isError"], true);
        assert_eq!(
            tool(&mut s, "save_project", json!({ "path": project }))["isError"],
            false
        );
        assert_eq!(tool(&mut s, "undo", json!({}))["isError"], false);
        tool(&mut s, "open", json!({ "path": project }));
        assert_eq!(s.session.as_ref().unwrap().state().end, 48_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn said(r: &Value) -> Value {
        assert_eq!(r["isError"], false, "{r}");
        serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn an_agent_automates_in_seconds_and_hertz() {
        let dir = tmp("automation");
        let a = wav(&dir, "hit.wav");
        let mut s = Server::new(false);
        tool(&mut s, "new_project", json!({}));
        tool(&mut s, "import_files", json!({ "paths": [a] }));
        let v = said(&tool(&mut s, "get_project", json!({})));
        let track = v["tracks"][0]["id"].clone();
        assert_eq!(v["automationLanes"], json!([]));
        let add =
            json!({ "commands": [{ "type": "add_device", "channel": track, "kind": "filter" }] });
        let v = said(&tool(&mut s, "apply", add));
        let device = v["tracks"][0]["chain"][0]["id"].clone();
        let cutoff = json!({ "type": "device_param", "device": device, "param": "cutoffHz" });

        // A sweep is one call.
        let v = said(&tool(
            &mut s,
            "apply",
            json!({ "label": "open the filter", "commands": [{
                "type": "add_automation", "target": cutoff,
                "points": [{ "time": 0.1, "value": 200 }, { "time": 0.4, "value": 8000, "shape": "hold" }]
            }] }),
        ));
        let clip = &v["automationLanes"][0]["clips"][0];
        assert_eq!(clip["target"], cutoff);
        assert_eq!(clip["name"], "C1 Track 1 · Filter · Cutoff");
        assert_eq!(clip["unit"], "hz");
        assert_eq!(
            (&clip["start"], &clip["length"]),
            (&json!(4800), &json!(14_400))
        );
        assert_eq!(clip["startSeconds"], 0.1);
        assert_eq!(clip["lengthSeconds"], 0.3);
        assert_eq!(
            clip["points"],
            json!([{ "time": 0.1, "value": 200.0 }, { "time": 0.4, "value": 8000.0, "shape": "hold" }])
        );
        assert!(v.get("warnings").is_none());
        // Halfway is halfway to the ear.
        let p = s.session.as_ref().unwrap().project().clone();
        let t = dawg_core::Target::DeviceParam {
            device: device.as_u64().unwrap(),
            param: dawg_core::ParamKey::new("cutoffHz").unwrap(),
        };
        let mid = p.automated_travel(t, 12_000).unwrap();
        let hz = p.control(t).unwrap().value(mid);
        assert!((hz - (200f32 * 8000.0).sqrt()).abs() < 0.5, "{hz}");

        // The same points after a move in the same call, then set the knob:
        // it works, and says why nothing changes.
        let id = clip["id"].clone();
        let v = said(&tool(
            &mut s,
            "apply",
            json!({ "commands": [
                { "type": "move_automation", "clip": id, "start": 0 },
                { "type": "set_automation", "clip": id, "points": [
                    { "time": 0, "value": 100 }, { "time": 0.2, "value": 1000, "tension": 0.5 }, { "time": 0.3, "value": 50 }
                ] },
                { "type": "set_device", "device": device, "params": { "kind": "filter", "cutoffHz": 500 } }
            ] }),
        ));
        let clip = &v["automationLanes"][0]["clips"][0];
        assert_eq!(clip["startSeconds"], 0.0);
        assert_eq!(
            clip["points"][1],
            json!({ "time": 0.2, "value": 1000.0, "tension": 0.5 })
        );
        let warned = v["warnings"].as_array().unwrap();
        assert_eq!(warned.len(), 1);
        let w = warned[0].as_str().unwrap();
        assert!(
            w.contains("Filter · Cutoff") && w.contains(&format!("clip {id}")),
            "{w}"
        );

        // Choices and power by their values, a flat clip, and what's refused.
        let v = said(&tool(
            &mut s,
            "apply",
            json!({ "commands": [
                { "type": "add_automation", "target": { "type": "device_param", "device": device, "param": "type" },
                  "points": [{ "time": 0, "value": "low_pass", "shape": "hold" }, { "time": 0.2, "value": "high_pass" }] },
                { "type": "add_automation", "target": { "type": "device_on", "device": device },
                  "points": [{ "time": 0, "value": true, "shape": "hold" }, { "time": 0.25, "value": false }] },
                { "type": "add_automation", "target": { "type": "volume", "channel": 0 }, "from": 0, "to": 0.5 }
            ] }),
        ));
        let all: Vec<&Value> = v["automationLanes"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|l| l["clips"].as_array().unwrap())
            .collect();
        let of = |name: &str| {
            *all.iter()
                .find(|c| c["name"].as_str().unwrap().ends_with(name))
                .unwrap()
        };
        assert_eq!(of("Type")["points"][1]["value"], "high_pass");
        assert_eq!(of("Power")["points"][1]["value"], false);
        assert_eq!(of("Master · Volume")["points"][0]["value"], 0.0);
        let pan = json!({ "type": "pan", "channel": track });
        for (bad, why) in [
            (
                json!({ "target": cutoff, "points": [{ "at": 0, "value": 1 }] }),
                "time",
            ),
            (
                json!({ "target": cutoff, "points": [{ "time": 1, "value": 1 }] }),
                "to must be after",
            ),
            (
                json!({ "target": cutoff, "start": 0, "length": 10 }),
                "seconds",
            ),
            (
                json!({ "target": pan, "from": 1, "points": [{ "time": 0, "value": 0 }, { "time": 2, "value": 0 }] }),
                "before",
            ),
            (
                json!({ "target": { "type": "pan", "channel": 0 }, "from": 0, "to": 1 }),
                "no pan",
            ),
            (
                json!({ "target": { "type": "device_param", "device": device, "param": "type" }, "points": [{ "time": 0, "value": "comb" }, { "time": 1, "value": "notch" }] }),
                "one of",
            ),
        ] {
            let mut c = bad.clone();
            c["type"] = json!("add_automation");
            let r = tool(&mut s, "apply", json!({ "commands": [c] }));
            assert_eq!(r["isError"], true, "{bad}");
            let e = r["content"][0]["text"].as_str().unwrap();
            assert!(e.starts_with("commands[0]: ") && e.contains(why), "{e}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_take_is_one_undo_step_around_the_users_edits() {
        let dir = tmp("take");
        let a = wav(&dir, "hit.wav");
        let mut s = Server::new(false);
        tool(&mut s, "open", json!({ "path": a }));
        let clip = s.session.as_ref().unwrap().state().tracks[0].clips[0].id;
        let gain = |db: f64| json!({ "commands": [{ "type": "set_clip_gain", "clip": clip, "gain_db": db }] });
        assert_eq!(
            tool(&mut s, "begin_take", json!({ "label": "duck it" }))["isError"],
            false
        );
        tool(&mut s, "apply", gain(-3.0));
        tool(&mut s, "apply", gain(-6.0));
        let labels = |s: &Server| -> Vec<String> {
            s.session
                .as_ref()
                .unwrap()
                .state()
                .history
                .into_iter()
                .map(|e| e.label)
                .collect()
        };
        assert_eq!(labels(&s), ["AI: duck it"]);
        // The user edits mid-take: theirs stays separate.
        s.session
            .as_mut()
            .unwrap()
            .apply(
                &dawg_core::Command::SetClipFades {
                    clip,
                    fade_in: 10,
                    fade_out: 0,
                    curve_in: None,
                    curve_out: None,
                },
                false,
            )
            .unwrap();
        tool(&mut s, "apply", gain(-9.0));
        tool(&mut s, "apply", gain(-12.0));
        assert_eq!(labels(&s), ["AI: duck it", "Fades", "AI: duck it (cont.)"]);
        let r = tool(&mut s, "end_take", json!({}));
        assert!(r["content"][0]["text"].as_str().unwrap().contains("4 edit"));
        assert_eq!(tool(&mut s, "end_take", json!({}))["isError"], true);
        tool(&mut s, "apply", gain(-1.0));
        assert_eq!(labels(&s).last().unwrap(), "AI: edit");
        tool(&mut s, "undo", json!({}));
        tool(&mut s, "undo", json!({}));
        assert_eq!(
            s.session.as_ref().unwrap().clip(clip).unwrap().gain,
            10f32.powf(-6.0 / 20.0)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
