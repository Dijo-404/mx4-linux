//! Runs with a fake niri, fake helpers and a fake keyboard; nothing reaches the desktop.

use std::cell::RefCell;
use std::fs;
use std::path::Path;

use tempfile::TempDir;

use super::*;
use crate::config::{MAX_STEPS, default_config};
use crate::input::tests::{Keys, fake_input};
use crate::niri::tests::{HANDLED, Requests, fake_niri, script, window_reply};

const CTRL: u16 = 29;
const C: u16 = 46;
const V: u16 = 47;
const NEVER: &dyn Fn(usize) -> bool = &|_| false;

fn document(action: Value) -> Config {
    let mut document = serde_json::to_value(default_config()).unwrap();
    let mut fields =
        json!({"label": "Test routine", "steps": [{"type": "delay", "milliseconds": 0}]});
    for (key, value) in action.as_object().unwrap() {
        fields[key] = value.clone();
    }
    document["actions"]["test"] = fields;
    Config::from_value(document).unwrap()
}

struct Desktop {
    executor: Executor,
    keys: Arc<Mutex<Keys>>,
    niri: Requests,
    launched: Arc<Mutex<Vec<String>>>,
    toggles: ToggleState,
    directory: TempDir,
}

/// Every helper logs its arguments, one per line, and its input.
fn desktop() -> Desktop {
    let directory = tempfile::tempdir().unwrap();
    let (niri, requests) = fake_niri(directory.path(), |request| match request {
        Value::String(_) => window_reply(1, "kitty"),
        _ => HANDLED.to_owned(),
    });
    let (input, keys) = fake_input(directory.path());
    let launched = Arc::new(Mutex::new(Vec::new()));
    let log = launched.clone();
    let mut executor = Executor::new(move |desktop_id| {
        log.lock().unwrap().push(desktop_id.to_owned());
        Ok(())
    });
    executor.niri = niri;
    executor.input = input;
    Desktop {
        executor,
        keys,
        niri: requests,
        launched,
        toggles: ToggleState::default(),
        directory,
    }
}

impl Desktop {
    fn select(&self, config: &Config, adjustment: Option<Direction>) -> Selection {
        self.toggles
            .select(config, "test", adjustment, None)
            .unwrap()
    }

    fn run_with(&self, config: &Config, cancelled: &dyn Fn(usize) -> bool) -> Result<Outcome> {
        let selection = self.select(config, None);
        self.executor
            .execute(&selection, &self.toggles, cancelled, None)
    }

    fn run(&self, steps: Value) -> Result<Outcome> {
        self.run_with(&document(json!({"steps": steps})), NEVER)
    }

    fn helper(&self, name: &str, body: &str) {
        let log = r#"{ printf '%s\n' "${0##*/}" "$@"; } >> "${0%/*}/log""#;
        script(&self.directory.path().join(name), &format!("{log}\n{body}"));
    }

    fn log(&self) -> String {
        read(&self.directory.path().join("log"))
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn message<T: std::fmt::Debug>(result: Result<T>) -> String {
    result.unwrap_err().to_string()
}

fn chord(codes: [u16; 2]) -> [(u16, bool); 4] {
    let [first, second] = codes;
    [
        (first, true),
        (second, true),
        (second, false),
        (first, false),
    ]
}

#[test]
fn a_worker_thread_can_run_actions() {
    fn shared<T: Send + Sync>() {}
    shared::<Executor>();
    shared::<ToggleState>();
    shared::<Selection>();
}

#[test]
fn a_preview_has_no_effects() {
    let desktop = desktop();
    let steps = json!([
        {"type": "niri", "action": "screenshot"},
        {"type": "command", "argv": ["echo", "$(no shell)"]},
        {"type": "application", "desktop_id": "org.example.Editor.desktop"},
        {"type": "shortcut", "keys": ["CTRL", "C"]},
        {"type": "text", "text": "typed text"},
        {"type": "date", "format": "moon-phase"},
        {"type": "clipboard", "operation": "clear"},
        {"type": "pointer", "operation": "click", "button": "left", "count": 2},
        {"type": "local", "operation": "bell"},
        {"type": "delay", "milliseconds": 1},
    ]);
    let config = document(json!({
        "steps": steps,
        "app_id": "test.app",
        "adjustment": {
            "increase": [{"type": "shortcut", "keys": ["VOLUMEUP"]}],
            "decrease": [{"type": "shortcut", "keys": ["VOLUMEDOWN"]}],
        },
    }));
    let preview = desktop.select(&config, None).preview().unwrap();
    assert_eq!(
        serde_json::to_string(&preview).unwrap(),
        format!(
            r#"{{"ok":true,"action_id":"test","label":"Test routine","completed":0,"dry_run":true,"steps":{steps},"condition":{{"app_id":"test.app","evaluated":false}}}}"#
        )
    );
    let preview = desktop.select(&config, Some(Direction::Increase)).preview();
    let preview = serde_json::to_value(preview.unwrap()).unwrap();
    assert_eq!(
        preview["steps"],
        json!([{"type": "shortcut", "keys": ["VOLUMEUP"]}])
    );
    assert_eq!(preview["adjustment"], "increase");
    assert!(desktop.niri.lock().unwrap().is_empty());
    assert_eq!(desktop.keys.lock().unwrap().opened, 0);
}

#[test]
fn unknown_and_unsupported_actions_are_refused() {
    let toggles = ToggleState::default();
    let config = default_config();
    let select = |id, adjustment| message(toggles.select(&config, id, adjustment, None).map(drop));
    assert_eq!(select("none", None), "Unknown Smart Action 'none'.");
    assert_eq!(
        select("copy", Some(Direction::Increase)),
        "Smart Action 'copy' does not support adjustment."
    );
}

#[test]
fn a_condition_skips_all_steps_for_another_application() {
    let desktop = desktop();
    let steps =
        json!([{"type": "local", "operation": "bell"}, {"type": "niri", "action": "screenshot"}]);
    let config = document(json!({"steps": steps, "app_id": "right.app"}));
    let outcome = desktop.run_with(&config, NEVER).unwrap();
    assert_eq!(
        serde_json::to_string(&outcome).unwrap(),
        r#"{"ok":false,"action_id":"test","label":"Test routine","completed":0,"dry_run":false,"steps":[],"skipped":true,"reason":"Requires focused app_id 'right.app'."}"#
    );
    assert_eq!(*desktop.niri.lock().unwrap(), [json!("FocusedWindow")]);
}

#[test]
fn steps_run_in_order_for_the_matching_application() {
    let desktop = desktop();
    let config = document(json!({
        "steps": [
            {"type": "niri", "action": "focus-workspace-up"},
            {"type": "delay", "milliseconds": 0},
            {"type": "application", "desktop_id": "org.example.Editor.desktop"},
            {"type": "niri", "action": "focus-workspace-down", "args": []},
        ],
        "app_id": "kitty",
    }));
    let outcome = desktop.run_with(&config, NEVER).unwrap();
    assert!(outcome.ok);
    assert_eq!(outcome.completed, 4);
    assert_eq!(
        outcome.steps,
        [
            json!({"type": "niri"}),
            json!({"type": "delay"}),
            json!({"type": "application", "desktop_id": "org.example.Editor.desktop"}),
            json!({"type": "niri"}),
        ]
    );
    assert_eq!(
        *desktop.launched.lock().unwrap(),
        ["org.example.Editor.desktop"]
    );
    assert_eq!(
        *desktop.niri.lock().unwrap(),
        [
            json!("FocusedWindow"),
            json!({"Action": {"FocusWorkspaceUp": {}}}),
            json!({"Action": {"FocusWorkspaceDown": {}}}),
        ]
    );
}

#[test]
fn cancellation_stops_before_the_next_step() {
    let desktop = desktop();
    let steps =
        json!([{"type": "niri", "action": "screenshot"}, {"type": "niri", "action": "screenshot"}]);
    let config = document(json!({"steps": steps}));
    let run = |limit| message(desktop.run_with(&config, &|completed| completed >= limit));
    assert_eq!(
        run(0),
        "Smart Action 'Test routine' stopped after 0/2 steps: cancelled."
    );
    assert!(desktop.niri.lock().unwrap().is_empty());
    assert_eq!(
        run(1),
        "Smart Action 'Test routine' stopped after 1/2 steps: cancelled."
    );
    assert_eq!(desktop.niri.lock().unwrap().len(), 1);
}

#[test]
fn delays_and_the_time_limit_are_checked() {
    let cancelled = || false;
    let guard = Guard::new(&cancelled, Duration::from_millis(30));
    assert_eq!(guard.timeout(), Duration::from_millis(100));
    let begin = Instant::now();
    assert_eq!(
        message(guard.delay(Duration::from_secs(30))),
        "the action exceeded its two-minute time limit."
    );
    assert!(begin.elapsed() < Duration::from_secs(10));
    let guard = Guard::new(&cancelled, Duration::from_secs(60));
    let begin = Instant::now();
    guard.delay(Duration::from_millis(70)).unwrap();
    assert!(begin.elapsed() >= Duration::from_millis(70));
    assert_eq!(guard.timeout(), Duration::from_secs(5));
}

#[test]
fn a_command_gets_its_literal_arguments_and_is_not_waited_for() {
    let desktop = desktop();
    let program = desktop.directory.path().join("app");
    script(
        &program,
        r#"printf '%s|' "$@" > "$0.new"; cut -d' ' -f6 /proc/$$/stat >> "$0.new"; mv "$0.new" "$0.log"; exec sleep 0.3"#,
    );
    let argv = json!([program, "--title", "$(touch nope); quoted 'title'"]);
    let outcome = desktop
        .run(json!([{"type": "command", "argv": argv}]))
        .unwrap();
    let pid = outcome.steps[0]["pid"].as_u64().unwrap();
    assert_eq!(outcome.steps, [json!({"type": "command", "pid": pid})]);
    let process = format!("/proc/{pid}");
    let limit = Instant::now() + Duration::from_secs(20);
    while Path::new(&process).exists() {
        assert!(Instant::now() < limit, "the child was not reaped");
        thread::sleep(Duration::from_millis(5));
    }
    let log = read(&desktop.directory.path().join("app.log"));
    let (arguments, session) = log.rsplit_once('|').unwrap();
    assert_eq!(arguments, "--title|$(touch nope); quoted 'title'");
    assert_eq!(session.trim(), pid.to_string());

    let error = message(desktop.run(json!([{"type": "command", "argv": ["/no/such/app"]}])));
    assert!(
        error.contains("after 0/1 steps: Cannot launch /no/such/app: "),
        "{error}"
    );
}

#[test]
fn one_keyboard_is_opened_when_needed_and_kept() {
    let desktop = desktop();
    let copy = json!([{"type": "shortcut", "keys": ["CTRL", "C"]}]);
    assert_eq!(desktop.keys.lock().unwrap().opened, 0);
    desktop.run(copy.clone()).unwrap();
    desktop.run(copy).unwrap();
    {
        let keys = desktop.keys.lock().unwrap();
        assert_eq!((keys.opened, keys.closed), (1, 0));
        assert_eq!(keys.events, [chord([CTRL, C]), chord([CTRL, C])].concat());
    }
    desktop.executor.input.close();
    assert_eq!(desktop.keys.lock().unwrap().closed, 1);
}

#[test]
fn pressed_keys_are_released_after_a_failure_or_cancellation() {
    let desktop = desktop();
    let steps = json!([{"type": "shortcut", "keys": ["CTRL", "C"]}]);
    desktop.keys.lock().unwrap().broken = Some((C, true));
    assert!(message(desktop.run(steps.clone())).ends_with("steps: device failed"));
    assert_eq!(desktop.keys.lock().unwrap().events, chord([CTRL, C]));

    // Cancelled while Ctrl is down.
    *desktop.keys.lock().unwrap() = Keys::default();
    let config = document(json!({"steps": steps}));
    let keys = desktop.keys.clone();
    let cancelled = move |_| !keys.lock().unwrap().events.is_empty();
    assert!(message(desktop.run_with(&config, &cancelled)).ends_with("steps: cancelled."));
    let keys = desktop.keys.lock().unwrap();
    assert_eq!(keys.events, [(CTRL, true), (CTRL, false)]);
    assert_eq!(keys.closed, 0);
}

#[test]
fn a_keyboard_that_cannot_release_is_removed() {
    let desktop = desktop();
    desktop.keys.lock().unwrap().broken = Some((C, false));
    let steps = json!([{"type": "shortcut", "keys": ["CTRL", "C"]}]);
    let error = message(desktop.run(steps));
    assert!(
        error.contains("disconnected while releasing keys"),
        "{error}"
    );
    let keys = desktop.keys.lock().unwrap();
    assert_eq!(keys.events, chord([CTRL, C])); // Ctrl is released all the same.
    assert_eq!(keys.closed, 1);
}

#[test]
fn a_missing_keyboard_explains_the_setup() {
    let desktop = desktop();
    desktop.keys.lock().unwrap().denied = true;
    let error = message(desktop.run(json!([{"type": "shortcut", "keys": ["CTRL", "C"]}])));
    assert!(
        error.contains("need wtype on a supported Wayland desktop or access to /dev/uinput"),
        "{error}"
    );

    // Niri key bindings never see wtype input, although wtype itself exits successfully.
    desktop.helper("wtype", "");
    for keys in [
        json!(["SUPER", "T"]),
        json!(["VOLUMEUP"]),
        json!(["BRIGHTNESSUP"]),
        json!(["SYSRQ"]),
        json!(["ALT", "SHIFT", "TAB"]),
        json!(["ALT", "F4"]),
    ] {
        let error = message(desktop.run(json!([{"type": "shortcut", "keys": keys}])));
        assert!(
            error.contains("to the desktop; this shortcut needs access to /dev/uinput"),
            "{error}"
        );
    }
    assert_eq!(desktop.log(), "");
}

#[test]
fn wtype_sends_what_it_can_and_the_keyboard_the_rest() {
    let desktop = desktop();
    desktop.helper("wtype", "");
    desktop
        .run(json!([{"type": "shortcut", "keys": ["CTRL", "SHIFT", "C"]}]))
        .unwrap();
    let expected = "wtype -M ctrl -M shift -P c -s 25 -p c -m shift -m ctrl ";
    assert_eq!(desktop.log().replace('\n', " "), expected);
    assert_eq!(desktop.keys.lock().unwrap().opened, 0);
    desktop
        .run(json!([{"type": "shortcut", "keys": ["CTRL", "PROG1"]}]))
        .unwrap();
    assert_eq!(desktop.keys.lock().unwrap().events, chord([CTRL, 148]));
    assert_eq!(desktop.log().replace('\n', " "), expected);
}

#[test]
fn a_failed_wtype_is_not_replaced_by_another_way() {
    let desktop = desktop();
    desktop.helper(
        "wtype",
        "echo 'Compositor does not support the virtual keyboard protocol' >&2; exit 1",
    );
    for step in [
        json!({"type": "shortcut", "keys": ["CTRL", "C"]}),
        json!({"type": "text", "text": "a"}),
    ] {
        let error = message(desktop.run(json!([step])));
        assert!(
            error.ends_with(
                "wtype failed: Compositor does not support the virtual keyboard protocol"
            ),
            "{error}"
        );
    }
    assert_eq!(desktop.keys.lock().unwrap().opened, 0);
}

#[test]
fn text_is_typed_literally_in_chunks() {
    let desktop = desktop();
    desktop.helper(
        "wtype",
        r#"printf %s "$2" >> "$0.text"; printf '%s\n' "${#2}" >> "$0.sizes""#,
    );
    let special = "-M ctrl; $(no shell) नमस्ते ✓\nnext line\t!";
    let text = format!("{special}{}", "✓".repeat(700));
    desktop
        .run(json!([{"type": "text", "text": text}]))
        .unwrap();
    let written = desktop.directory.path().join("wtype.text");
    assert_eq!(read(&written), text);
    assert_eq!(desktop.log().matches("wtype\n--\n").count(), 3);

    fs::remove_file(&written).unwrap();
    let config = document(json!({"steps": [{"type": "text", "text": text}]}));
    let error = message(desktop.run_with(&config, &|_| written.exists()));
    assert!(error.contains("cancelled"), "{error}");
    assert_eq!(read(&written).chars().count(), 256);
}

#[test]
fn text_is_pasted_without_wtype() {
    let desktop = desktop();
    let steps = json!([{"type": "text", "text": "Unicode ✓\n"}]);
    let error = message(desktop.run(steps.clone()));
    assert!(error.contains("Clipboard helper is unavailable"), "{error}");
    assert_eq!(desktop.keys.lock().unwrap().opened, 0);

    desktop.helper("wl-copy", r#"cat > "$0.text""#);
    desktop.run(steps).unwrap();
    assert_eq!(desktop.log(), "wl-copy\n--type\ntext/plain;charset=utf-8\n");
    assert_eq!(
        read(&desktop.directory.path().join("wl-copy.text")),
        "Unicode ✓\n"
    );
    assert_eq!(desktop.keys.lock().unwrap().events, chord([CTRL, V]));
}

#[test]
fn a_date_is_typed_but_never_shown() {
    let desktop = desktop();
    let steps = json!([{"type": "date", "format": "iso-date"}]);
    desktop.helper("wtype", "");
    let outcome = desktop.run(steps.clone()).unwrap();
    assert_eq!(outcome.steps, [json!({"type": "date"})]);
    let log = desktop.log();
    let date = log.trim().rsplit('\n').next().unwrap();
    assert!(
        chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok(),
        "{log}"
    );

    desktop.helper("wtype", r#"echo "cannot type $2" >&2; exit 1"#);
    let error = message(desktop.run(steps));
    assert!(
        error.ends_with(
            "Date text could not be inserted; input may be partial: wtype failed: cannot type <date>"
        ),
        "{error}"
    );
}

#[test]
fn the_clipboard_is_changed_without_showing_it() {
    let desktop = desktop();
    let steps = |operation| json!([{"type": "clipboard", "operation": operation}]);
    desktop.helper("wl-copy", r#"[ "$1" = --clear ] || cat > "$0.text""#);
    desktop.helper(
        "wl-paste",
        r#"case "$*" in --list-types) printf 'text/html\ntext/plain\n';; *) printf 'private text\n\n';; esac"#,
    );
    let outcome = desktop.run(steps("upper")).unwrap();
    assert_eq!(outcome.steps, [json!({"type": "clipboard"})]);
    let copied = desktop.directory.path().join("wl-copy.text");
    assert_eq!(read(&copied), "PRIVATE TEXT\n\n");
    let read_log = "wl-paste\n--list-types\nwl-paste\n--no-newline\n--type\ntext/plain\n";
    let write_log = "wl-copy\n--type\ntext/plain;charset=utf-8\n";
    assert_eq!(desktop.log(), format!("{read_log}{write_log}"));

    let log = desktop.directory.path().join("log");
    fs::remove_file(&log).unwrap();
    desktop.run(steps("clear")).unwrap();
    assert_eq!(desktop.log(), "wl-copy\n--clear\n");

    // Cancelled after reading: nothing is written.
    fs::remove_file(&log).unwrap();
    let config = document(json!({"steps": steps("upper")}));
    let error = message(desktop.run_with(&config, &|_| read(&log).contains("--no-newline")));
    assert!(error.contains("cancelled"), "{error}");
    assert!(!desktop.log().contains("wl-copy"));

    fs::remove_file(&log).unwrap();
    desktop.helper("wl-paste", "echo image/png");
    let error = message(desktop.run(steps("plain")));
    assert!(
        error.contains("does not offer supported plain text"),
        "{error}"
    );
    assert_eq!(desktop.log(), "wl-paste\n--list-types\n");
}

#[derive(Default)]
struct Local {
    refuse: bool,
    calls: RefCell<Vec<String>>,
}

impl LocalUtilities for Local {
    fn preflight(&self, steps: &[Step]) -> Result<()> {
        self.calls
            .borrow_mut()
            .push(format!("preflight {}", steps.len()));
        ensure!(!self.refuse, "deleted profile");
        Ok(())
    }

    fn perform(&self, step: &LocalStep, guard: &Guard) -> Result<()> {
        guard.check()?;
        self.calls.borrow_mut().push(format!("{step:?}"));
        Ok(())
    }
}

#[test]
fn local_steps_need_the_application_and_its_consent() {
    let desktop = desktop();
    let config = document(json!({"steps": [
        {"type": "niri", "action": "screenshot"},
        {"type": "local", "operation": "adapt-to-app", "enabled": false},
        {"type": "local", "operation": "bell"},
    ]}));
    let selection = desktop.select(&config, None);
    let run = |local: Option<&dyn LocalUtilities>| {
        desktop
            .executor
            .execute(&selection, &desktop.toggles, NEVER, local)
    };
    assert!(message(run(None)).ends_with("Local utilities require the native controller."));
    let refusing = Local {
        refuse: true,
        ..Local::default()
    };
    assert!(message(run(Some(&refusing))).ends_with("after 0/3 steps: deleted profile"));
    assert_eq!(*refusing.calls.borrow(), ["preflight 3"]);
    assert!(desktop.niri.lock().unwrap().is_empty());

    let local = Local::default();
    let outcome = run(Some(&local)).unwrap();
    assert_eq!(
        outcome.steps,
        [
            json!({"type": "niri"}),
            json!({"type": "local", "operation": "adapt-to-app"}),
            json!({"type": "local", "operation": "bell", "requested": true}),
        ]
    );
    let calls = ["preflight 3", "AdaptToApp { enabled: false }", "Bell"];
    assert_eq!(*local.calls.borrow(), calls);
}

fn delay(milliseconds: u32) -> Value {
    json!([{"type": "delay", "milliseconds": milliseconds}])
}

/// The delay of the selected choice, which tells the choices apart.
fn choice(desktop: &Desktop, config: &Config) -> u32 {
    match desktop.select(config, None).steps() {
        [Step::Delay { milliseconds }] => *milliseconds,
        steps => panic!("{steps:?}"),
    }
}

fn toggle(extra: Value) -> Config {
    let mut action = json!({"steps": delay(0), "toggle_steps": [delay(1), delay(2)]});
    for (key, value) in extra.as_object().unwrap() {
        action[key] = value.clone();
    }
    document(action)
}

#[test]
fn a_toggle_advances_only_after_a_complete_run() {
    let desktop = desktop();
    let config = toggle(json!({"adjustment": {"increase": delay(7), "decrease": delay(8)}}));
    for expected in [0, 1, 2, 0] {
        assert_eq!(choice(&desktop, &config), expected);
        desktop.run_with(&config, NEVER).unwrap();
    }
    assert_eq!(choice(&desktop, &config), 1);
    assert!(desktop.run_with(&config, &|_| true).is_err());
    // Cancelled after its last step.
    assert!(
        desktop
            .run_with(&config, &|completed| completed == 1)
            .is_err()
    );
    let adjustment = desktop.select(&config, Some(Direction::Decrease));
    assert_eq!(adjustment.steps(), [Step::Delay { milliseconds: 8 }]);
    let run = |selection| {
        desktop
            .executor
            .execute(selection, &desktop.toggles, NEVER, None)
    };
    assert_eq!(
        run(&adjustment).unwrap().adjustment,
        Some(Direction::Decrease)
    );
    assert_eq!(choice(&desktop, &config), 1);

    // Another definition begins at its first choice, and so does the old one afterwards.
    let changed = toggle(json!({"label": "New definition"}));
    assert_eq!(choice(&desktop, &changed), 0);
    desktop.run_with(&changed, NEVER).unwrap();
    assert_eq!(choice(&desktop, &config), 0);
    // Without choices nothing is remembered.
    let plain = document(json!({"steps": delay(0)}));
    desktop.run_with(&plain, NEVER).unwrap();
    assert_eq!(choice(&desktop, &changed), 0);

    let elsewhere = toggle(json!({"app_id": "another.app"}));
    assert!(!desktop.run_with(&elsewhere, NEVER).unwrap().ok);
    assert_eq!(choice(&desktop, &elsewhere), 0);
}

#[test]
fn two_runs_of_the_same_choice_advance_once() {
    let desktop = desktop();
    let config = toggle(json!({}));
    let (first, second) = (desktop.select(&config, None), desktop.select(&config, None));
    for selection in [&first, &second] {
        let run = desktop
            .executor
            .execute(selection, &desktop.toggles, NEVER, None);
        assert!(run.unwrap().ok);
    }
    assert_eq!(choice(&desktop, &config), 1);
}

#[test]
fn a_reload_keeps_unchanged_toggles_and_invalidates_the_others() {
    let desktop = desktop();
    let (config, changed) = (toggle(json!({})), toggle(json!({"label": "Changed"})));
    let toggles = &desktop.toggles;
    let run = |selection: &Selection| {
        desktop
            .executor
            .execute(selection, toggles, NEVER, None)
            .unwrap();
    };
    toggles.observe(&config.actions);
    let token = toggles.tokens()["test"];
    run(&desktop.select(&config, None));
    toggles.observe(&config.actions);
    assert_eq!(toggles.tokens()["test"], token);
    assert_eq!(choice(&desktop, &config), 1);

    // A selection from before a change does not count, even if the change is undone.
    let old = desktop.select(&config, None);
    toggles.observe(&changed.actions);
    toggles.observe(&config.actions);
    assert_ne!(toggles.tokens()["test"], token);
    run(&old);
    assert_eq!(choice(&desktop, &config), 0);
    // Nor does one that the ring showed before the change.
    run(&toggles.select(&config, "test", None, Some(token)).unwrap());
    assert_eq!(choice(&desktop, &config), 0);
    // Nor one of a definition that is not the loaded one.
    run(&desktop.select(&changed, None));
    assert_eq!(choice(&desktop, &changed), 0);
    let token = toggles.tokens()["test"];
    run(&toggles.select(&config, "test", None, Some(token)).unwrap());
    assert_eq!(choice(&desktop, &config), 1);

    toggles.observe(&default_config().actions);
    assert!(!toggles.tokens().contains_key("test"));
    toggles.observe(&config.actions);
    assert_eq!(choice(&desktop, &config), 0);
}

#[test]
fn the_step_limit_can_be_run() {
    let desktop = desktop();
    let steps: Vec<Value> = vec![json!({"type": "delay", "milliseconds": 0}); MAX_STEPS];
    assert_eq!(desktop.run(steps.into()).unwrap().completed, MAX_STEPS);
}
