//! Check the terminal invocation as well as its result. Only literal field
//! projections and bounded tool discovery are eligible. Never run the command.
use super::*;
use serde_json::Value;

static PROJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"^(?:const ([a-zA-Z_][a-zA-Z_0-9]*)\s*=\s*require\(["']\./package\.json["']\);\s*)?(?:console\.log|process\.stdout\.write)\((?:JSON\.stringify\()?\[?((?:[a-zA-Z_][a-zA-Z_0-9]*|require\(["']\./package\.json["']\))(?:\.[a-zA-Z0-9_-]+)+(?:,\s*(?:[a-zA-Z_][a-zA-Z_0-9]*|require\(["']\./package\.json["']\))(?:\.[a-zA-Z0-9_-]+)+)*)\]?\)?\);?$"#
).unwrap()
});
static EXEC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?s)^\s*(?:const|let|var)\s+(\w+)\s*=\s*await\s+tools\.exec_command\(\s*\{\s*["']?cmd["']?\s*:\s*("(?:[^"\\]|\\.)*")\s*((?:,\s*["']?(?:workdir|max_output_tokens|yield_time_ms)["']?\s*:\s*(?:"[^"\\]*"|[0-9]+)\s*)*)\}\s*\)\s*;?\s*text\(\s*(\w+)(?:\.output(?:\.trim(?:Start|End)?\(\))?)?\s*\)\s*;?\s*$"#
).unwrap()
});
static DISCOVERY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"^\s*(?:const|let)\s+(\w+)\s*=\s*ALL_TOOLS\.filter\(\s*\w+\s*=>\s*/[a-zA-Z_|]+/i?\.test\(\s*\w+\.name\s*\+\s*" "\s*\+\s*\w+\.description\)\s*\)\s*;?\s*text\((\w+)\)\s*;?\s*$"#
).unwrap()
});

static PYTHON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"^import json;\s*(?:([A-Za-z_]\w*)\s*=\s*json\.load\(open\(["'](?:\./)?package\.json["']\)\);\s*)?(?:print\((?:[A-Za-z_]\w*|json\.load\(open\(["'](?:\./)?package\.json["']\)\))(?:\[["'][A-Za-z_:0-9-]+["']\])+(?:,\s*[A-Za-z_]\w*(?:\[["'][A-Za-z_:0-9-]+["']\])+)*\);?\s*)+$"#
).unwrap()
});

fn projection(command: &str) -> bool {
    // A pipe inside this literal jq projection only unpacks the selected
    // array. A pipe outside the quoted filter would execute a second command.
    static ARRAY_FIELDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^jq -r '\[\s*\.[A-Za-z0-9_.-]+(?:,\s*\.[A-Za-z0-9_.-]+){0,4}\s*\] *\| *\.\[\]' package\.json$"
    ).unwrap()
    });
    if command.len() <= 512
        && ARRAY_FIELDS.is_match(command)
        && !command.chars().any(char::is_control)
    {
        return true;
    }
    if command.len() > 768
        || command
            .chars()
            .any(|c| c.is_control() || matches!(c, '$' | '&' | '|' | '>' | '<' | '#' | '\u{60}'))
    {
        return false;
    }
    if command.replace(r#""\n""#, "").contains('\\') {
        return false;
    }
    let Some(words) = shlex::split(command) else {
        return false;
    };
    match words.as_slice() {
        [program, flag, expr]
            if matches!(program.as_str(), "python3" | "python") && flag == "-c" =>
        {
            PYTHON.is_match(expr) && expr.contains("package.json")
        }
        [program, flag, expr] if program == "node" && (flag == "-e" || flag == "-p") => {
            let script = if flag == "-p" {
                format!("console.log({expr})")
            } else {
                expr.clone()
            };
            let script = script.replace(
                r#"JSON.parse(require("fs").readFileSync("package.json", "utf8"))"#,
                r#"require("./package.json")"#,
            );
            static NEXT_LINE: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"(\.[A-Za-z0-9_-]+)\);\s*console\.log\(").unwrap());
            let script = NEXT_LINE.replace_all(&script, "$1,");
            // Pure string rendering of the same literal field projections.
            let script = script.replace(r#"+"\n"+"#, ",").replace(r#"+"\n""#, "");
            let script = if script.contains("String(") {
                static FIELD: LazyLock<Regex> = LazyLock::new(|| {
                    Regex::new(r"String\(([A-Za-z_]\w*(?:\.[A-Za-z0-9_-]+)+)\)").unwrap()
                });
                FIELD.replace_all(&script, "$1").into_owned()
            } else {
                script
            };
            let Some(m) = PROJECT.captures(&script) else {
                return false;
            };
            let binding = m.get(1).map(|s| s.as_str());
            m[2].split(',').all(|item| {
                let item = item.trim();
                item.starts_with("require(")
                    || binding.is_some_and(|name| {
                        item.strip_prefix(name)
                            .is_some_and(|suffix| suffix.starts_with('.'))
                    })
            })
        }
        [program, flag, fields, path]
            if program == "jq" && flag == "-r" && path == "package.json" =>
        {
            fields.split(',').all(|f| {
                f.trim().starts_with('.')
                    && f.trim()
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
        }
        _ => false,
    }
}

fn read_only_call(row: &Value, cwd: &Path) -> bool {
    match row["type"].as_str() {
        Some("custom_tool_call") if row["name"] == "exec" => {
            let Some(script) = row["input"].as_str().filter(|s| s.len() <= 2048) else {
                return false;
            };
            if let Some(m) = DISCOVERY.captures(script) {
                return m[1] == m[2];
            }
            let Some(fields) = EXEC.captures(script) else {
                return false;
            };
            if fields[1] != fields[4] {
                return false;
            }
            let params = &fields[3];
            if params.contains("workdir")
                && !cwd
                    .to_str()
                    .is_some_and(|p| params.contains(&format!("\"{p}\"")))
            {
                return false;
            }
            serde_json::from_str::<String>(&fields[2]).is_ok_and(|cmd| projection(&cmd))
        }
        Some("function_call") if row["name"] == "exec_command" => {
            let Some(args) = row["arguments"]
                .as_str()
                .and_then(|v| serde_json::from_str::<Value>(v).ok())
            else {
                return false;
            };
            args.as_object().is_some_and(|a| {
                a.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "cmd" | "workdir" | "max_output_tokens" | "yield_time_ms"
                    )
                })
            }) && args
                .get("workdir")
                .is_none_or(|v| v.as_str().is_some_and(|s| Path::new(s) == cwd))
                && args["cmd"].as_str().is_some_and(projection)
        }
        _ => false,
    }
}

fn reserved_spawn(item: &Value, handle: &str) -> bool {
    let Some(args) = item["arguments"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    else {
        return false;
    };
    args["task_name"] == handle
        && [
            ("model", "gpt-6-luna"),
            ("agent_type", "worker"),
            ("fork_turns", "none"),
            ("reasoning_effort", "high"),
        ]
        .iter()
        .all(|(key, expected)| args[*key].is_null() || args[*key] == *expected)
}

/// Use only bytes covered by the authenticated cursor. A gap, a rewrite, or a
/// tool whose result is still outstanding must never be classified as quiet.
pub(super) fn verified(
    events: &[Event],
    cursor: &crate::observer_contract::Cursor,
    cwd: &Path,
    launch: &Launch,
) -> bool {
    let (Some(first), Some(last)) = (events.first(), events.last()) else {
        return false;
    };
    if cursor.offset > 64 * 1024 * 1024
        || last.end_byte.saturating_sub(first.start_byte) > 1024 * 1024
        || events.iter().any(|e| {
            e.source_identity != cursor.source_identity || e.source_path != cursor.source_path
        })
    {
        return false;
    }
    let path = Path::new(&cursor.source_path);
    let Ok(Some(live)) = crate::observer_capture::opening_cursor(path, &first.primary_id) else {
        return false;
    };
    if live.source_identity != cursor.source_identity {
        return false;
    }
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file.take(cursor.offset).read_to_end(&mut bytes).is_err()
        || bytes.len() as u64 != cursor.offset
        || crate::identity::sha256(&bytes) != cursor.prefix_sha256
    {
        return false;
    }
    let Some(span) = bytes.get(first.start_byte as usize..last.end_byte as usize) else {
        return false;
    };
    let mut pending = std::collections::BTreeSet::new();
    let mut spawn = None;
    let mut confirmed = false;
    for line in span.split(|c| *c == b'\n').filter(|line| !line.is_empty()) {
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            return false;
        };
        if row["type"] == "event_msg"
            && row["payload"]["type"] == "item_completed"
            && row["payload"]["thread_id"] == first.primary_id
        {
            let activity = &row["payload"]["item"];
            if activity["type"] == "SubAgentActivity"
                && activity["kind"] == "started"
                && activity["agent_path"] == "/root/observer"
                && activity["agent_thread_id"] == launch.observer
                && spawn
                    .as_deref()
                    .is_some_and(|id: &str| activity["id"] == id)
            {
                confirmed = true;
            }
        }
        if row["type"] != "response_item" {
            continue;
        }
        let item = &row["payload"];
        match item["type"].as_str() {
            Some("function_call" | "custom_tool_call") => {
                let Some(id) = item["call_id"].as_str() else {
                    return false;
                };
                if item["type"] == "function_call" && item["name"] == "spawn_agent" {
                    if spawn.is_some() || !reserved_spawn(item, launch.handle) {
                        return false;
                    }
                    spawn = Some(id.to_owned());
                } else if !read_only_call(item, cwd) {
                    return false;
                }
                if !pending.insert(id.to_owned()) {
                    return false;
                }
            }
            Some("function_call_output" | "custom_tool_call_output") => {
                if !item["call_id"]
                    .as_str()
                    .is_some_and(|id| pending.remove(id))
                {
                    return false;
                }
            }
            Some("message" | "reasoning" | "agent_message" | "additional_tools") => (),
            _ => return false,
        }
    }
    pending.is_empty() && (spawn.is_none() || confirmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn printing_a_trimmed_projection_still_rejects_other_code() {
        let allowed = |expr: &str| {
            let input = format!(
                r#"const r = await tools.exec_command({{cmd:"jq -r .name package.json",max_output_tokens:50}}); text({expr})"#
            );
            read_only_call(
                &serde_json::json!({"type":"custom_tool_call","name":"exec","input":input}),
                Path::new("."),
            )
        };
        for expr in [
            "r.output.trim()",
            "r.output.trimEnd()",
            "r.output.trimStart()",
        ] {
            assert!(allowed(expr), "{expr}");
        }
        for expr in [
            "other.output.trim()",
            "r.output.trim(callback())",
            "r.output.replace(/x/, 'y')",
            "r.output.trim()); send(r",
        ] {
            assert!(!allowed(expr), "{expr}");
        }
    }

    #[test]
    fn a_similar_name_is_not_the_reserved_worker() {
        let call = |name: &str, effort: &str| {
            serde_json::json!({"arguments":serde_json::json!(
            {"task_name":name,"reasoning_effort":effort}).to_string()})
        };
        let reserved = "kpopper_observer_123";
        assert!(reserved_spawn(&call(reserved, "high"), reserved));
        assert!(!reserved_spawn(
            &call("kpopper_observer_124", "high"),
            reserved
        ));
        assert!(!reserved_spawn(&call(reserved, "low"), reserved));
    }
    #[test]
    fn mixed_or_dynamic_commands_require_review() {
        assert!(projection("node -p 'require(\"./package.json\").version'"));
        assert!(projection(
            "node -e 'const p=require(\"./package.json\"); console.log(p.name, p.version)'"
        ));
        assert!(projection(
            r#"node -e 'const o=require("./package.json"); console.log(o.name); console.log(o.version)'"#
        ));
        assert!(projection("jq -r '.version' package.json"));
        assert!(projection("jq -r '[.name, .version] | .[]' package.json"));
        assert!(!projection("jq -r '[.name, .version]' | .[] package.json"));
        assert!(!projection(
            "jq -r '[.name, .version] | .[]' package.json | cat"
        ));
        for cmd in [
            "node -p 'process.exit(1)'",
            "jq -r .name package.json; echo extra",
            "node -e 'const p=require(\"./package.json\"); other(); console.log(p.name)'",
            "node -p 'require(\"./package.json\").name' && write",
            "jq -r .a other.json",
        ] {
            assert!(!projection(cmd), "{cmd}");
        }
    }
}
