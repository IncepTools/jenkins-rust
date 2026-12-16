//! The files stock Jenkins reads, as Jenkins (core 2.596 in `jenkins/`) and its plugins write
//! them. Where each shape was checked is noted per function; see `bench/README.md` for the
//! list and for what is not checked.
//!
//! No `plugin="name@version"` attributes are written: they are informational, and the
//! generator must not invent plugin versions.

use std::fmt::Write as _;

use crate::xml::Xml;

/// One build's metadata.
#[derive(Debug, Clone)]
pub struct BuildInfo {
    /// Build number.
    pub number: u32,
    /// Queue item id.
    pub queue_id: u64,
    /// Scheduled time, ms since the epoch.
    pub timestamp_ms: u64,
    /// Start time, ms since the epoch.
    pub start_ms: u64,
    /// Duration in ms.
    pub duration_ms: u64,
    /// `SUCCESS`, `UNSTABLE` or `FAILURE`.
    pub result: &'static str,
    /// What started the build.
    pub cause: Cause,
    /// Workspace path on the built-in node.
    pub workspace: String,
}

/// Build causes (core classes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// `hudson.model.Cause$UserIdCause` with user id `bench`.
    User,
    /// `hudson.triggers.TimerTrigger$TimerTriggerCause`.
    Timer,
}

/// User id written into user causes and log lines.
pub const BENCH_USER: &str = "bench";

fn cause_action(x: &mut Xml, cause: Cause) {
    // Shape from jenkins/test/src/test/resources/hudson/model/`CauseTest`/jobs/fs/builds/1/build.xml
    // (`causeBag` is a LinkedHashMap<Cause, Integer> in hudson.model.CauseAction).
    x.open("hudson.model.CauseAction", &[])
        .open("causeBag", &[("class", "linked-hash-map")])
        .open("entry", &[]);
    match cause {
        Cause::User => {
            x.open("hudson.model.Cause_-UserIdCause", &[])
                .leaf("userId", BENCH_USER)
                .close("hudson.model.Cause_-UserIdCause");
        }
        Cause::Timer => {
            x.empty("hudson.triggers.TimerTrigger_-TimerTriggerCause", &[]);
        }
    }
    x.leaf("int", "1")
        .close("entry")
        .close("causeBag")
        .close("hudson.model.CauseAction");
}

/// `config.xml` of a freestyle project (`<project>`, alias in `hudson.model.Items`). Field
/// names checked against `AbstractProject`/`Project` and the test resource
/// `hudson/model/CauseTest/jobs/fs/config.xml`; the shell builder is `hudson.tasks.Shell`
/// (`command` field of `CommandInterpreter`); the archiver fields are `ArtifactArchiver`'s.
pub fn freestyle_config(command: &str, archive_glob: Option<&str>) -> String {
    let mut x = Xml::new();
    x.open("project", &[])
        .empty("actions", &[])
        .leaf("description", "Synthetic freestyle job (jr-bench-gen)")
        .leaf("keepDependencies", "false")
        .empty("properties", &[])
        .empty("scm", &[("class", "hudson.scm.NullSCM")])
        .leaf("canRoam", "true")
        .leaf("disabled", "false")
        .leaf("blockBuildWhenDownstreamBuilding", "false")
        .leaf("blockBuildWhenUpstreamBuilding", "false")
        .empty("triggers", &[])
        .leaf("concurrentBuild", "false")
        .open("builders", &[])
        .open("hudson.tasks.Shell", &[])
        .leaf("command", command)
        .close("hudson.tasks.Shell")
        .close("builders");
    match archive_glob {
        Some(glob) => {
            x.open("publishers", &[])
                .open("hudson.tasks.ArtifactArchiver", &[])
                .leaf("artifacts", glob)
                .leaf("allowEmptyArchive", "false")
                .leaf("onlyIfSuccessful", "false")
                .leaf("fingerprint", "false")
                .leaf("defaultExcludes", "true")
                .leaf("caseSensitive", "true")
                .leaf("followSymlinks", "true")
                .close("hudson.tasks.ArtifactArchiver")
                .close("publishers");
        }
        None => {
            x.empty("publishers", &[]);
        }
    }
    x.empty("buildWrappers", &[]).close("project");
    x.finish()
}

/// `config.xml` of a Pipeline job (`<flow-definition>`, workflow-job). Shape from the
/// workflow-support 1035 test resources (`SimpleXStreamStorageTest/.../jobs/test0/config.xml`).
pub fn pipeline_config(script: &str) -> String {
    let mut x = Xml::new();
    x.open("flow-definition", &[])
        .leaf("description", "Synthetic Pipeline job (jr-bench-gen)")
        .leaf("keepDependencies", "false")
        .empty("properties", &[])
        .open(
            "definition",
            &[(
                "class",
                "org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition",
            )],
        )
        .leaf("script", script)
        .leaf("sandbox", "true")
        .close("definition")
        .empty("triggers", &[])
        .leaf("disabled", "false")
        .close("flow-definition");
    x.finish()
}

/// `config.xml` of a folder (`CloudBees` Folders plugin). Minimal: the plugin fills in its
/// default views and icon when the fields are missing. Not checked against plugin source
/// (only its compiled jar was available); see `bench/README.md`.
pub fn folder_config() -> String {
    let mut x = Xml::new();
    x.open("com.cloudbees.hudson.plugins.folder.Folder", &[])
        .leaf("description", "Synthetic folder (jr-bench-gen)")
        .empty("properties", &[])
        .empty("healthMetrics", &[])
        .close("com.cloudbees.hudson.plugins.folder.Folder");
    x.finish()
}

/// `builds/<n>/build.xml` of a freestyle build (`<build>`, alias in `hudson.model.Run`).
/// Fields from `Run` and `AbstractBuild`, order as in the `CauseTest` resource.
pub fn freestyle_build(b: &BuildInfo) -> String {
    let mut x = Xml::new();
    x.open("build", &[]).open("actions", &[]);
    cause_action(&mut x, b.cause);
    x.close("actions")
        .leaf("queueId", &b.queue_id.to_string())
        .leaf("timestamp", &b.timestamp_ms.to_string())
        .leaf("startTime", &b.start_ms.to_string())
        .leaf("result", b.result)
        .leaf("duration", &b.duration_ms.to_string())
        .leaf("charset", "UTF-8")
        .leaf("keepLog", "false")
        .leaf("builtOn", "")
        .leaf("workspace", &b.workspace)
        .empty("scm", &[("class", "hudson.scm.NullChangeLogParser")])
        .close("build");
    x.finish()
}

/// `StepEndNode` and `FlowEndNode` carry only `startId` (fields checked with `javap` on the
/// workflow-api 1429 and workflow-cps 4403 jars), no `descriptorId`.
///
/// Ids of the flow nodes of every generated Pipeline build: start, stage, stage body, `sh`,
/// body end, stage end, end.
pub const PIPELINE_SH_NODE: u32 = 5;
/// The last node id (`FlowEndNode`), also the head and the `iota`.
pub const PIPELINE_LAST_NODE: u32 = 8;

/// `builds/<n>/build.xml` of a completed Pipeline build (`<flow-build>`, workflow-job; alias
/// found in the 1624 jar). Shape from the workflow-support 1035 test resources, completed:
/// top-level `result`, `completed` true, execution `done` true. `storageDir` names the
/// directory of the flow node store (`workflow-completed` for completed builds, a constant in
/// the workflow-cps 4403 jar).
pub fn pipeline_build(b: &BuildInfo, script: &str) -> String {
    let mut x = Xml::new();
    x.open("flow-build", &[]).open("actions", &[]);
    cause_action(&mut x, b.cause);
    let last = PIPELINE_LAST_NODE.to_string();
    x.close("actions")
        .leaf("queueId", &b.queue_id.to_string())
        .leaf("timestamp", &b.timestamp_ms.to_string())
        .leaf("startTime", &b.start_ms.to_string())
        .leaf("result", b.result)
        .leaf("duration", &b.duration_ms.to_string())
        .leaf("charset", "UTF-8")
        .leaf("keepLog", "false")
        .open(
            "execution",
            &[(
                "class",
                "org.jenkinsci.plugins.workflow.cps.CpsFlowExecution",
            )],
        )
        .leaf("result", b.result)
        .leaf("script", script)
        .empty("loadedScripts", &[("class", "map")])
        .leaf("durabilityHint", "PERFORMANCE_OPTIMIZED")
        .empty("timings", &[("class", "map")])
        .empty("internalCalls", &[("class", "sorted-set")])
        .leaf("sandbox", "true")
        .leaf("iota", &last)
        .leaf("head", &format!("1:{last}"))
        .leaf("start", "2")
        .leaf("done", "true")
        .leaf("resumeBlocked", "false")
        .leaf("storageDir", "workflow-completed")
        .close("execution")
        .leaf("completed", "true")
        .empty("checkouts", &[("class", "hudson.util.PersistedList")])
        .close("flow-build");
    x.finish()
}

struct Node<'a> {
    id: u32,
    class: &'a str,
    parent: Option<u32>,
    descriptor: Option<&'a str>,
    start_id: Option<u32>,
    result: Option<&'a str>,
    /// Argument name and value of `ArgumentsActionImpl`.
    argument: Option<(&'a str, &'a str)>,
    body: bool,
    label: Option<&'a str>,
    log: bool,
}

const STAGE_STEP: &str = "org.jenkinsci.plugins.workflow.support.steps.StageStep";
const SHELL_STEP: &str = "org.jenkinsci.plugins.workflow.steps.durable_task.ShellStep";

/// `builds/<n>/workflow-completed/flowNodeStore.xml`: the flow graph of a completed build,
/// as `BulkFlowNodeStorage` writes it (shape from the workflow-support 1035 test resource
/// `BulkFlowNodeStorageTest/.../workflow/flowNodeStore.xml`, which uses double quotes in the
/// declaration). Graph: `stage('Build') { sh '...' }`.
#[allow(clippy::too_many_lines)] // One literal table of seven nodes.
pub fn flow_node_store(b: &BuildInfo, stage: &str, command: &str) -> String {
    let plain = Node {
        id: 0,
        class: "",
        parent: None,
        descriptor: None,
        start_id: None,
        result: None,
        argument: None,
        body: false,
        label: None,
        log: false,
    };
    let nodes = [
        Node {
            id: 2,
            class: "org.jenkinsci.plugins.workflow.graph.FlowStartNode",
            ..plain
        },
        Node {
            id: 3,
            class: "cps.n.StepStartNode",
            parent: Some(2),
            descriptor: Some(STAGE_STEP),
            argument: Some(("name", stage)),
            log: true,
            ..plain
        },
        Node {
            id: 4,
            class: "cps.n.StepStartNode",
            parent: Some(3),
            descriptor: Some(STAGE_STEP),
            body: true,
            label: Some(stage),
            ..plain
        },
        Node {
            id: PIPELINE_SH_NODE,
            class: "cps.n.StepAtomNode",
            parent: Some(4),
            descriptor: Some(SHELL_STEP),
            argument: Some(("script", command)),
            log: true,
            ..plain
        },
        Node {
            id: 6,
            class: "cps.n.StepEndNode",
            parent: Some(PIPELINE_SH_NODE),
            start_id: Some(4),
            body: true,
            ..plain
        },
        Node {
            id: 7,
            class: "cps.n.StepEndNode",
            parent: Some(6),
            start_id: Some(3),
            ..plain
        },
        Node {
            id: PIPELINE_LAST_NODE,
            class: "org.jenkinsci.plugins.workflow.graph.FlowEndNode",
            parent: Some(7),
            start_id: Some(2),
            result: Some(b.result),
            ..plain
        },
    ];

    let mut x = Xml::with_declaration("<?xml version=\"1.1\" encoding=\"UTF-8\"?>");
    x.open("linked-hash-map", &[]);
    let step = b.duration_ms / u64::from(PIPELINE_LAST_NODE);
    for (i, n) in (0u64..).zip(nodes.iter()) {
        let id = n.id.to_string();
        x.open("entry", &[]).leaf("string", &id).open("Tag", &[]);
        x.open("node", &[("class", n.class)]);
        match n.parent {
            Some(p) => {
                x.open("parentIds", &[])
                    .leaf("string", &p.to_string())
                    .close("parentIds");
            }
            None => {
                x.empty("parentIds", &[]);
            }
        }
        x.leaf("id", &id);
        if let Some(s) = n.start_id {
            x.leaf("startId", &s.to_string());
        }
        if let Some(d) = n.descriptor {
            x.leaf("descriptorId", d);
        }
        if let Some(r) = n.result {
            x.leaf("result", r);
        }
        x.close("node").open("actions", &[]);
        if n.log {
            x.empty("s.a.LogStorageAction", &[]);
        }
        if let Some((name, value)) = n.argument {
            x.open("cps.a.ArgumentsActionImpl", &[])
                .open("arguments", &[])
                .open("entry", &[])
                .leaf("string", name)
                .leaf("string", value)
                .close("entry")
                .close("arguments")
                .empty("sensitiveVariables", &[])
                .leaf("isUnmodifiedBySanitization", "true")
                .close("cps.a.ArgumentsActionImpl");
        }
        if n.body {
            x.empty("wf.a.BodyInvocationAction", &[]);
        }
        if let Some(l) = n.label {
            x.open("wf.a.LabelAction", &[])
                .leaf("displayName", l)
                .close("wf.a.LabelAction");
        }
        x.open("wf.a.TimingAction", &[])
            .leaf("startTime", &(b.start_ms + i * step).to_string())
            .close("wf.a.TimingAction");
        x.close("actions").close("Tag").close("entry");
    }
    x.close("linked-hash-map");
    x.finish()
}

/// One fingerprint record.
#[derive(Debug, Clone)]
pub struct FingerprintInfo {
    /// 32 lower-case hex digits (the MD5 Jenkins would compute).
    pub md5: String,
    /// Creation time, ms since the epoch.
    pub timestamp_ms: u64,
    /// Job full name and build number that produced the file.
    pub original: (String, u32),
    /// File name.
    pub file_name: String,
    /// Job full name and the build ranges that used the file.
    pub usages: Vec<(String, Vec<(u32, u32)>)>,
}

/// `fingerprints/xx/yy/<rest>.xml`, written exactly as `FileFingerprintStorage.save`'s fast
/// path writes it (printed line by line, no newline after the root element). The timestamp
/// uses `XStream`'s `DateConverter` default pattern `yyyy-MM-dd HH:mm:ss.S z` in UTC.
pub fn fingerprint(f: &FingerprintInfo) -> String {
    use crate::xml::escape;
    let mut s = String::with_capacity(400);
    s.push_str("<?xml version='1.1' encoding='UTF-8'?>\n<fingerprint>\n  <timestamp>");
    s.push_str(&xstream_date(f.timestamp_ms));
    s.push_str("</timestamp>\n  <original>\n    <name>");
    s.push_str(&escape(&f.original.0));
    s.push_str("</name>\n    <number>");
    s.push_str(&f.original.1.to_string());
    s.push_str("</number>\n  </original>\n  <md5sum>");
    s.push_str(&f.md5);
    s.push_str("</md5sum>\n  <fileName>");
    s.push_str(&escape(&f.file_name));
    s.push_str("</fileName>\n  <usages>\n");
    for (job, ranges) in &f.usages {
        s.push_str("    <entry>\n      <string>");
        s.push_str(&escape(job));
        s.push_str("</string>\n      <ranges>");
        s.push_str(&serialize_ranges(ranges));
        s.push_str("</ranges>\n    </entry>\n");
    }
    s.push_str("  </usages>\n  <facets/>\n</fingerprint>");
    s
}

/// `Fingerprint.RangeSet.ConverterImpl.serialize`: `a` for a single build, `a-b` (inclusive)
/// for a range, comma-separated. Ranges are `[start, end)` like Jenkins' `Range`.
pub fn serialize_ranges(ranges: &[(u32, u32)]) -> String {
    let mut out = String::new();
    for &(start, end) in ranges {
        if !out.is_empty() {
            out.push(',');
        }
        if end == start + 1 {
            out.push_str(&start.to_string());
        } else {
            // Writing to a String cannot fail.
            let _ = write!(out, "{start}-{}", end.saturating_sub(1));
        }
    }
    out
}

/// Formats ms since the epoch as `XStream`'s default date: `2026-01-01 00:00:00.0 UTC`.
/// `S` in `SimpleDateFormat` prints the milliseconds without padding.
pub fn xstream_date(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{millis} UTC",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (H. Hinnant's
/// `civil_from_days`, for non-negative days).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_match_xstream_default() {
        assert_eq!(xstream_date(0), "1970-01-01 00:00:00.0 UTC");
        // 2026-01-01T00:00:00.005Z
        assert_eq!(xstream_date(1_767_225_600_005), "2026-01-01 00:00:00.5 UTC");
        // 2024-02-29T23:59:59.123Z (leap day)
        assert_eq!(
            xstream_date(1_709_251_199_123),
            "2024-02-29 23:59:59.123 UTC"
        );
    }

    #[test]
    fn ranges_match_rangeset_serialize() {
        assert_eq!(serialize_ranges(&[(1, 2)]), "1");
        assert_eq!(serialize_ranges(&[(1, 4), (7, 8)]), "1-3,7");
    }
}
