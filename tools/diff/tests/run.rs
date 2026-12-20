//! End-to-end: two local HTTP servers stand in for the stock and migrated controllers. Each
//! comparison kind is shown to catch a real difference, and each normalisation rule kind is
//! shown to hide exactly what it names and nothing else.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use jr_diff::{
    BodyOutcome, CliLauncher, Credentials, JsonDifferenceKind, Report, RunError, RunOptions,
    Scenario, Secret, Target, run_scenario,
};

#[derive(Clone)]
struct Side {
    right: bool,
    polls: Arc<AtomicUsize>,
}

impl Side {
    fn pick<T>(&self, left: T, right: T) -> T {
        if self.right { right } else { left }
    }
}

async fn same() -> &'static str {
    "hello"
}

async fn bytes(State(s): State<Side>) -> &'static str {
    s.pick("hello world", "hello wOrld")
}

async fn status(State(s): State<Side>) -> StatusCode {
    s.pick(StatusCode::OK, StatusCode::NOT_FOUND)
}

async fn header(State(s): State<Side>) -> Response {
    let v = s.pick("a", "b");
    let session = s.pick("session-1111", "session-2222");
    ([("x-thing", v), ("x-session", session)], "same body").into_response()
}

async fn big(State(s): State<Side>) -> Vec<u8> {
    let mut v = vec![b'x'; 1024 * 1024];
    if s.right {
        if let Some(last) = v.last_mut() {
            *last = b'y';
        }
    }
    v
}

async fn json(State(s): State<Side>) -> Response {
    let body = s.pick(
        r#"{"a":1,"timestamp":1000,"list":[1,2]}"#,
        r#"{"list":[1,2],"timestamp":2000,"a":2}"#,
    );
    ([("content-type", "application/json")], body).into_response()
}

async fn json_volatile(State(s): State<Side>) -> &'static str {
    s.pick(
        r#"{"builds":[{"n":1,"timestamp":1},{"n":2,"timestamp":2}]}"#,
        r#"{"builds":[{"n":1,"timestamp":9},{"n":2,"timestamp":8}]}"#,
    )
}

async fn not_json() -> &'static str {
    "<html>not json</html>"
}

async fn page(State(s): State<Side>) -> &'static str {
    s.pick(
        r#"<p data-crumb-value="aaaa">Build #1</p>"#,
        r#"<p data-crumb-value="bbbb">Build #1</p>"#,
    )
}

async fn page_changed(State(s): State<Side>) -> &'static str {
    s.pick(
        r#"<p data-crumb-value="aaaa">Build #1</p>"#,
        r#"<p data-crumb-value="bbbb">Build #2</p>"#,
    )
}

async fn crumb(State(s): State<Side>) -> Response {
    let c = s.pick("crumb-left", "crumb-right");
    (
        [(
            "set-cookie",
            s.pick("JSESSIONID=l; Path=/", "JSESSIONID=r; Path=/"),
        )],
        format!(r#"{{"crumbRequestField":"Jenkins-Crumb","crumb":"{c}"}}"#),
    )
        .into_response()
}

/// Refuses a POST without this side's crumb and session cookie, like Jenkins' CSRF filter.
async fn build(State(s): State<Side>, headers: HeaderMap) -> StatusCode {
    let crumb = headers.get("jenkins-crumb").and_then(|v| v.to_str().ok());
    let cookie = headers.get("cookie").and_then(|v| v.to_str().ok());
    let ok = crumb == Some(s.pick("crumb-left", "crumb-right"))
        && cookie == Some(s.pick("JSESSIONID=l", "JSESSIONID=r"));
    if ok {
        StatusCode::CREATED
    } else {
        StatusCode::FORBIDDEN
    }
}

/// 404 first (no build yet), then building, then done with a side-specific result.
async fn poll(State(s): State<Side>) -> Response {
    let n = s.polls.fetch_add(1, Ordering::SeqCst);
    match n {
        0 => StatusCode::NOT_FOUND.into_response(),
        1 => r#"{"building":true}"#.into_response(),
        _ => {
            let result = s.pick("SUCCESS", "FAILURE");
            format!(r#"{{"building":false,"result":"{result}"}}"#).into_response()
        }
    }
}

async fn never() -> &'static str {
    r#"{"building":true}"#
}

async fn auth(headers: HeaderMap) -> String {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("none")
        .to_owned()
}

async fn range(headers: HeaderMap) -> String {
    headers
        .get("range")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("none")
        .to_owned()
}

async fn serve(right: bool) -> String {
    let state = Side {
        right,
        polls: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/same", get(same))
        .route("/bytes", get(bytes))
        .route("/status", get(status))
        .route("/header", get(header))
        .route("/big", get(big))
        .route("/json", get(json))
        .route("/json-volatile", get(json_volatile))
        .route("/not-json", get(not_json))
        .route("/page", get(page))
        .route("/page-changed", get(page_changed))
        .route("/crumbIssuer/api/json", get(crumb))
        .route("/job/a/build", post(build))
        .route("/poll", get(poll))
        .route("/never", get(never))
        .route("/auth", get(auth))
        .route("/range", get(range))
        .with_state(state);
    // Port 0: the OS picks a free ephemeral port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

const HEAD: &str = "version = 1\ncomponent = \"jr-logd\"\ncase = \"c\"\nwhat = \"test\"\n";

async fn run_with(body: &str, opts: &RunOptions) -> Result<(Report, String, String), RunError> {
    let (l, r) = (serve(false).await, serve(true).await);
    let s = Scenario::parse(&format!("{HEAD}{body}")).unwrap();
    let report = run_scenario(
        &s,
        &Target::parse(&l).unwrap(),
        &Target::parse(&r).unwrap(),
        opts,
    )
    .await?;
    Ok((report, l, r))
}

async fn run(body: &str) -> Report {
    run_with(body, &RunOptions::default()).await.unwrap().0
}

fn step(name: &str, path: &str, mode: &str) -> String {
    format!("[[step]]\nname = \"{name}\"\npath = \"{path}\"\nbody = \"{mode}\"\n")
}

#[tokio::test]
async fn identical_surfaces_pass() {
    let r = run(&[
        step("same-bytes", "/same", "bytes"),
        step("same-sha", "/same", "sha256"),
        step("same-text", "/same", "text"),
        step("same-json", "/not-json", "json"),
        step("ignore", "/bytes", "ignore"),
    ]
    .concat())
    .await;
    assert!(r.is_equal(), "{}", r.render_text());
    // `json` on a non-JSON body falls back to bytes and says so.
    assert!(r.steps[3].notes.iter().any(|n| n.contains("not JSON")));
}

#[tokio::test]
async fn status_difference_is_caught() {
    let r = run(&step("s", "/status", "ignore")).await;
    assert!(!r.is_equal());
    assert!(!r.has_errors());
    assert_eq!(
        (r.steps[0].left_status, r.steps[0].right_status),
        (Some(200), Some(404))
    );
    assert!(r.render_text().contains("status: 200 vs 404"));
}

#[tokio::test]
async fn header_difference_is_caught_and_only_named_headers_count() {
    let named =
        "[[step]]\nname = \"h\"\npath = \"/header\"\nheaders = [\"X-Thing\"]\nbody = \"bytes\"\n";
    let r = run(named).await;
    assert_eq!(r.steps[0].headers.len(), 1, "{}", r.render_text());
    assert_eq!(r.steps[0].headers[0].name, "x-thing");
    assert_eq!(r.steps[0].headers[0].left, ["a"]);
    assert_eq!(r.steps[0].headers[0].right, ["b"]);
    // x-thing and x-session differ, but a step that names neither compares neither.
    let r = run(&step("h", "/header", "bytes")).await;
    assert!(r.is_equal(), "{}", r.render_text());
}

#[tokio::test]
async fn regex_rule_normalises_a_header_value() {
    let body =
        "[[step]]\nname = \"h\"\npath = \"/header\"\nheaders = [\"X-Session\"]\nbody = \"bytes\"\n";
    let r = run(body).await;
    assert!(!r.is_equal(), "without the rule the session differs");
    let rule =
        "[[normalise]]\nregex = \"session-([0-9]+)\"\nreason = \"per-controller session id\"\n";
    let r = run(&format!("{body}{rule}")).await;
    assert!(r.is_equal(), "{}", r.render_text());
}

#[tokio::test]
async fn byte_difference_is_caught_at_its_offset() {
    let r = run(&step("b", "/bytes", "bytes")).await;
    let BodyOutcome::Bytes(b) = &r.steps[0].body else {
        panic!("{:?}", r.steps[0].body)
    };
    let f = b.first.as_ref().unwrap();
    assert_eq!(f.offset, 7);
    assert_eq!(f.left, b"orld");
    assert_eq!(f.right, b"Orld");
    assert!(!r.is_equal());
}

#[tokio::test]
async fn sha256_difference_is_caught_in_the_last_byte() {
    let r = run(&step("s", "/big", "sha256")).await;
    let BodyOutcome::Sha256 {
        left_len,
        right_len,
        left_sha256,
        right_sha256,
    } = &r.steps[0].body
    else {
        panic!("{:?}", r.steps[0].body)
    };
    assert_eq!((*left_len, *right_len), (1024 * 1024, 1024 * 1024));
    assert_ne!(left_sha256, right_sha256);
    assert_eq!(left_sha256.len(), 64);
    assert!(!r.is_equal());
    // Byte mode finds the same difference and says where.
    let r = run(&step("b", "/big", "bytes")).await;
    let BodyOutcome::Bytes(b) = &r.steps[0].body else {
        panic!()
    };
    assert_eq!(b.first.as_ref().unwrap().offset, 1024 * 1024 - 1);
}

#[tokio::test]
async fn json_pointer_rule_hides_only_the_named_field() {
    let s = step("j", "/json", "json");
    // Without the rule: `a` and `timestamp` differ; key order does not count.
    let r = run(&s).await;
    let BodyOutcome::Json { differences, total } = &r.steps[0].body else {
        panic!()
    };
    assert_eq!(*total, 2, "{differences:?}");
    // With it: only the real difference is left.
    let rule = "[[normalise]]\npointer = \"/timestamp\"\nreason = \"build start time\"\n";
    let r = run(&format!("{s}{rule}")).await;
    let BodyOutcome::Json { differences, total } = &r.steps[0].body else {
        panic!()
    };
    assert_eq!(*total, 1);
    assert_eq!(differences[0].pointer, "/a");
    assert_eq!(
        differences[0].kind,
        JsonDifferenceKind::Changed {
            left: "1".into(),
            right: "2".into()
        }
    );
    assert!(!r.is_equal());
}

#[tokio::test]
async fn json_wildcard_rule_covers_every_element() {
    let s = step("j", "/json-volatile", "json");
    assert!(!run(&s).await.is_equal());
    let rule = "[[normalise]]\npointer = \"/builds/*/timestamp\"\nreason = \"start times\"\n";
    let r = run(&format!("{s}{rule}")).await;
    assert!(r.is_equal(), "{}", r.render_text());
}

#[tokio::test]
async fn text_regex_rule_hides_the_crumb_but_not_a_content_change() {
    let rule =
        "[[normalise]]\nregex = 'data-crumb-value=\"([0-9a-f]+)\"'\nreason = \"CSRF crumb\"\n";
    let pages = [
        step("page", "/page", "text"),
        step("changed", "/page-changed", "text"),
    ]
    .concat();
    let r = run(&pages).await;
    assert!(!r.steps[0].is_equal(), "without the rule the crumb differs");
    let r = run(&format!("{pages}{rule}")).await;
    assert!(r.steps[0].is_equal(), "{}", r.render_text());
    assert!(
        !r.steps[1].is_equal(),
        "the rule must not hide `#1` vs `#2`"
    );
    let BodyOutcome::Text(b) = &r.steps[1].body else {
        panic!()
    };
    assert!(b.first.as_ref().unwrap().right.starts_with(b"2"));
}

#[tokio::test]
async fn rules_apply_only_to_the_steps_they_name() {
    let pages = [
        step("page", "/page", "text"),
        step("other", "/page", "text"),
    ]
    .concat();
    let rule = "[[normalise]]\nregex = 'data-crumb-value=\"([0-9a-f]+)\"'\nsteps = [\"page\"]\nreason = \"CSRF crumb\"\n";
    let r = run(&format!("{pages}{rule}")).await;
    assert!(r.steps[0].is_equal());
    assert!(!r.steps[1].is_equal());
}

#[tokio::test]
async fn post_fetches_and_sends_each_sides_crumb() {
    let s = "[[step]]\nname = \"trigger\"\nmethod = \"POST\"\npath = \"/job/a/build\"\nbody = \"ignore\"\n";
    let r = run(s).await;
    assert_eq!(r.steps[0].left_status, Some(201), "{}", r.render_text());
    assert!(r.is_equal(), "{}", r.render_text());
}

#[tokio::test]
async fn until_waits_then_compares_the_final_answer() {
    let s = "[[step]]\nname = \"wait\"\npath = \"/poll\"\nbody = \"json\"\n\
             until = { pointer = \"/building\", equals = false, timeout_secs = 10, interval_ms = 100 }\n";
    let r = run(s).await;
    assert!(!r.has_errors(), "{}", r.render_text());
    let BodyOutcome::Json { differences, total } = &r.steps[0].body else {
        panic!()
    };
    assert_eq!(*total, 1);
    assert_eq!(differences[0].pointer, "/result");
}

#[tokio::test]
async fn until_timeout_is_an_error_and_skips_the_rest() {
    let s = format!(
        "[[step]]\nname = \"wait\"\npath = \"/never\"\nbody = \"json\"\n\
         until = {{ pointer = \"/building\", equals = false, timeout_secs = 1, interval_ms = 100 }}\n{}",
        step("after", "/same", "bytes")
    );
    let r = run(&s).await;
    assert!(r.has_errors());
    let e = r.steps[0].error.as_ref().unwrap();
    assert!(e.contains("did not become false"), "{e}");
    assert_eq!(r.skipped, ["after"]);
}

#[tokio::test]
async fn transport_error_is_reported_without_the_url() {
    let s = Scenario::parse(&format!("{HEAD}{}", step("s", "/same", "bytes"))).unwrap();
    // Bind and drop: nothing listens on that port any more.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let dead = Target::parse(&format!("http://127.0.0.1:{port}")).unwrap();
    let live = Target::parse(&serve(false).await).unwrap();
    let r = run_scenario(&s, &live, &dead, &RunOptions::default())
        .await
        .unwrap();
    let e = r.steps[0].error.as_ref().unwrap();
    assert!(e.starts_with("right: connect error"), "{e}");
    assert!(!e.contains(&port.to_string()), "{e}");
}

#[tokio::test]
async fn buffered_bodies_are_bounded() {
    let opts = RunOptions {
        max_buffered_bytes: 1000,
        ..RunOptions::default()
    };
    let (r, _, _) = run_with(&step("t", "/big", "text"), &opts).await.unwrap();
    let e = r.steps[0].error.as_ref().unwrap();
    assert!(e.contains("larger than 1000 bytes"), "{e}");
    // Streamed modes are not bounded by it.
    let (r, _, _) = run_with(&step("b", "/big", "sha256"), &opts).await.unwrap();
    assert!(!r.has_errors());
}

#[tokio::test]
async fn credentials_are_sent_and_never_reported() {
    let opts = RunOptions {
        credentials: Some(Credentials {
            user: "alice".into(),
            token: Secret::new("tok"),
        }),
        ..RunOptions::default()
    };
    let (r, _, _) = run_with(&step("a", "/auth", "text"), &opts).await.unwrap();
    // Both sides saw the same Basic header, so the step is equal and shows no value.
    assert!(r.is_equal(), "{}", r.render_text());
    let json = serde_json::to_string(&r).unwrap();
    assert!(!json.contains("dG9r") && !json.contains("tok"), "{json}");
}

#[tokio::test]
async fn range_is_sent_to_both_sides() {
    let r = run(&format!(
        "{}range = \"bytes=-100\"\n",
        step("r", "/range", "text")
    ))
    .await;
    assert!(r.is_equal(), "{}", r.render_text());
    let json = serde_json::to_string(&r).unwrap();
    assert!(
        !json.contains("none"),
        "the Range header was not sent: {json}"
    );
}

#[cfg(unix)]
mod cli {
    use super::*;

    /// A stand-in for `jenkins-cli.jar`: `sh -c SCRIPT sh {url} <step args>`.
    fn launcher(right_url: &str) -> CliLauncher {
        let script = format!(
            r#"url="$1"; shift
[ "$JENKINS_URL" = "$url" ] || exit 9
case "$1" in
  echo) echo "server $url user ${{JENKINS_USER_ID:-none}}" ;;
  exit) [ "$url" = "{right_url}" ] && exit 3; exit 0 ;;
  stderr) [ "$url" = "{right_url}" ] && echo boom >&2; echo out ;;
esac"#
        );
        CliLauncher {
            program: "sh".into(),
            args: vec!["-c".into(), script, "sh".into(), "{url}".into()],
        }
    }

    async fn run_cli(body: &str) -> Report {
        let (l, r) = (serve(false).await, serve(true).await);
        let s = Scenario::parse(&format!("{HEAD}{body}")).unwrap();
        let opts = RunOptions {
            cli: Some(launcher(&r)),
            credentials: Some(Credentials {
                user: "alice".into(),
                token: Secret::new("tok"),
            }),
            ..RunOptions::default()
        };
        run_scenario(
            &s,
            &Target::parse(&l).unwrap(),
            &Target::parse(&r).unwrap(),
            &opts,
        )
        .await
        .unwrap()
    }

    fn cli_step(name: &str, arg: &str) -> String {
        format!("[[step]]\nname = \"{name}\"\ncli = [\"{arg}\"]\nbody = \"text\"\n")
    }

    #[tokio::test]
    async fn stdout_difference_is_caught_and_a_regex_rule_hides_the_url() {
        let s = cli_step("echo", "echo");
        let r = run_cli(&s).await;
        assert_eq!(r.steps[0].left_status, Some(0), "{}", r.render_text());
        assert!(!r.is_equal(), "the URLs differ by port");
        let rule = "[[normalise]]\nregex = 'server (http://127\\.0\\.0\\.1:[0-9]+)'\nreason = \"each side has its own URL\"\n";
        let r = run_cli(&format!("{s}{rule}")).await;
        assert!(r.is_equal(), "{}", r.render_text());
    }

    #[tokio::test]
    async fn exit_code_difference_is_caught() {
        let r = run_cli(&cli_step("exit", "exit")).await;
        assert_eq!(
            (r.steps[0].left_status, r.steps[0].right_status),
            (Some(0), Some(3))
        );
        assert!(!r.is_equal());
    }

    #[tokio::test]
    async fn stderr_difference_is_caught() {
        let r = run_cli(&cli_step("err", "stderr")).await;
        assert!(r.steps[0].body.is_equal(), "stdout is the same");
        let e = r.steps[0].stderr.as_ref().unwrap();
        assert_eq!((e.left_len, e.right_len), (0, 5));
        assert!(!r.is_equal());
    }

    #[tokio::test]
    async fn cli_steps_need_a_launcher() {
        let s = Scenario::parse(&format!("{HEAD}{}", cli_step("e", "echo"))).unwrap();
        let t = Target::parse("http://127.0.0.1:1").unwrap();
        let e = run_scenario(&s, &t, &t, &RunOptions::default()).await;
        assert!(matches!(e, Err(RunError::NoCli)));
    }

    #[tokio::test]
    async fn a_hung_cli_is_killed_at_the_step_timeout() {
        let s = Scenario::parse(&format!("{HEAD}{}", cli_step("e", "x"))).unwrap();
        let t = Target::parse("http://127.0.0.1:1").unwrap();
        let opts = RunOptions {
            step_timeout: Duration::from_millis(300),
            cli: Some(CliLauncher {
                program: "sh".into(),
                args: vec!["-c".into(), "sleep 30".into(), "sh".into()],
            }),
            ..RunOptions::default()
        };
        let started = std::time::Instant::now();
        let r = run_scenario(&s, &t, &t, &opts).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(r.steps[0].error.as_ref().unwrap().contains("longer than"));
    }
}
