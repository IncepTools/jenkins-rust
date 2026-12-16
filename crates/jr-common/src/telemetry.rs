//! Structured logging and optional OpenTelemetry trace export, shared by all services.
//!
//! Logs always go to stdout (text or JSON). Trace export is **off by default**. It turns on when
//! `[telemetry] otlp_endpoint` is set in the service config, or when the standard
//! `OTEL_EXPORTER_OTLP_ENDPOINT` environment variable is set. Spans are then sent over OTLP/HTTP
//! (protobuf) in batches.
//!
//! [`set_parent_from_headers`] reads a W3C `traceparent` header from an incoming request, so a
//! service span joins the trace that the Jenkins OpenTelemetry plugin started.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::http::HeaderMap;
use opentelemetry::propagation::{Extractor, TextMapPropagator as _};
use opentelemetry::trace::{TraceContextExt as _, TracerProvider as _};
use opentelemetry_otlp::WithExportConfig as _;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use serde::Deserialize;
use tracing::Dispatch;
use tracing::dispatcher::WeakDispatch;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::registry::LookupSpan;

/// Environment variable for the OTLP endpoint (OpenTelemetry specification).
pub const OTLP_ENDPOINT_ENV: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";

/// Log output format.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// Human-readable text, for local development.
    #[default]
    Text,
    /// One JSON object per line, for production log pipelines.
    Json,
}

/// The `[telemetry]` table of a service config. Every key is optional.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TelemetryConfig {
    /// Base URL of an OTLP/HTTP collector, for example `http://localhost:4318`. Spans go to
    /// `<otlp_endpoint>/v1/traces`. Unset (the default) means: use `OTEL_EXPORTER_OTLP_ENDPOINT`
    /// if that is set, otherwise export nothing.
    pub otlp_endpoint: Option<String>,
    /// Share of new traces to record, from 0.0 to 1.0. A trace started by the caller (with a
    /// `traceparent` header) follows the caller's sampling decision.
    pub sample_ratio: f64,
    /// Timeout for one export request.
    pub export_timeout_secs: u64,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            otlp_endpoint: None,
            sample_ratio: 1.0,
            export_timeout_secs: 10,
        }
    }
}

/// Errors setting up trace export.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// The OTLP exporter could not be built (for example, an invalid endpoint URL).
    #[error("cannot set up OTLP trace export: {0}")]
    Exporter(String),
}

/// Where spans go.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Endpoint {
    /// Full traces URL from the config file.
    Url(String),
    /// Let the exporter read `OTEL_EXPORTER_OTLP_ENDPOINT` (and related variables).
    FromEnv,
}

fn resolve_endpoint(cfg: &TelemetryConfig, env: Option<&str>) -> Option<Endpoint> {
    if let Some(base) = cfg
        .otlp_endpoint
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        return Some(Endpoint::Url(format!(
            "{}/v1/traces",
            base.trim().trim_end_matches('/')
        )));
    }
    env.filter(|s| !s.trim().is_empty())
        .map(|_| Endpoint::FromEnv)
}

/// Running telemetry. Call [`Telemetry::shutdown`] at the end of `main` to send the last spans.
#[derive(Debug)]
#[must_use = "call shutdown() so the last spans are exported"]
pub struct Telemetry {
    provider: SdkTracerProvider,
    exporting: bool,
}

impl Telemetry {
    /// Whether spans are exported.
    pub fn exporting(&self) -> bool {
        self.exporting
    }

    /// Flushes and stops the exporter. Runs on a blocking thread, bounded by `timeout`.
    pub async fn shutdown(self, timeout: Duration) {
        if !self.exporting {
            return;
        }
        let provider = self.provider;
        let result =
            tokio::task::spawn_blocking(move || provider.shutdown_with_timeout(timeout)).await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(%err, "trace exporter did not shut down cleanly"),
            Err(err) => tracing::warn!(%err, "trace exporter shutdown task failed"),
        }
    }
}

/// Initialises logging only (no trace export). Kept for callers without a `[telemetry]` table.
///
/// The level comes from the `RUST_LOG` environment variable (for example
/// `RUST_LOG=jr_logd=debug`), defaulting to `info`. Calling it twice is harmless: the second
/// call is ignored.
pub fn init_telemetry(format: LogFormat) {
    let provider = build_provider(None, &TelemetryConfig::default(), "jr");
    install(format, provider.tracer("jr"));
}

/// Initialises logging and, if configured, OpenTelemetry trace export for `service_name`
/// (the `service.name` resource attribute).
///
/// Spans always get OpenTelemetry trace and span ids, so JSON log lines carry `trace_id` and
/// `span_id` (and join the caller's trace) even when nothing is exported. The collector is
/// never contacted here: the exporter connects on the first export.
pub fn init_telemetry_with(
    format: LogFormat,
    cfg: &TelemetryConfig,
    service_name: &'static str,
) -> Result<Telemetry, TelemetryError> {
    let env = std::env::var(OTLP_ENDPOINT_ENV).ok();
    let exporter = match resolve_endpoint(cfg, env.as_deref()) {
        Some(endpoint) => Some(build_exporter(&endpoint, cfg)?),
        None => None,
    };
    let exporting = exporter.is_some();
    let provider = build_provider(exporter, cfg, service_name);
    install(format, provider.tracer(service_name));
    match (exporting, cfg.otlp_endpoint.is_some()) {
        (true, true) => tracing::info!(
            service_name,
            "exporting traces to the configured OTLP endpoint"
        ),
        (true, false) => tracing::info!(service_name, "exporting traces to {OTLP_ENDPOINT_ENV}"),
        (false, _) => {}
    }
    Ok(Telemetry {
        provider,
        exporting,
    })
}

fn build_exporter(
    endpoint: &Endpoint,
    cfg: &TelemetryConfig,
) -> Result<opentelemetry_otlp::SpanExporter, TelemetryError> {
    let timeout = Duration::from_secs(cfg.export_timeout_secs.max(1));
    let mut builder = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_timeout(timeout);
    if let Endpoint::Url(url) = endpoint {
        builder = builder.with_endpoint(url.clone());
    }
    builder
        .build()
        .map_err(|e| TelemetryError::Exporter(e.to_string()))
}

fn build_provider(
    exporter: Option<opentelemetry_otlp::SpanExporter>,
    cfg: &TelemetryConfig,
    service_name: &'static str,
) -> SdkTracerProvider {
    let ratio = if cfg.sample_ratio.is_finite() {
        cfg.sample_ratio.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let mut builder = SdkTracerProvider::builder()
        .with_sampler(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
            ratio,
        ))))
        .with_resource(Resource::builder().with_service_name(service_name).build());
    if let Some(exporter) = exporter {
        builder = builder.with_batch_exporter(exporter);
    }
    builder.build()
}

/// Shared slot for the installed dispatcher, so the JSON formatter can look up the
/// OpenTelemetry context of the current span without re-entering the dispatcher.
type DispatchCell = Arc<OnceLock<WeakDispatch>>;

fn install(format: LogFormat, tracer: opentelemetry_sdk::trace::Tracer) -> bool {
    let cell = DispatchCell::default();
    let dispatch = Dispatch::new(subscriber(format, tracer, &cell, std::io::stdout));
    let _ = cell.set(dispatch.downgrade());
    // Fails only if a subscriber is already set (e.g. in tests): ignore that.
    tracing::dispatcher::set_global_default(dispatch).is_ok()
}

fn subscriber<W>(
    format: LogFormat,
    tracer: opentelemetry_sdk::trace::Tracer,
    cell: &DispatchCell,
    writer: W,
) -> impl tracing::Subscriber + Send + Sync + 'static
where
    W: for<'w> tracing_subscriber::fmt::MakeWriter<'w> + Send + Sync + 'static,
{
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let fmt = match format {
        LogFormat::Text => tracing_subscriber::fmt::layer()
            .with_target(true)
            .with_writer(writer)
            .boxed(),
        LogFormat::Json => tracing_subscriber::fmt::layer()
            .json()
            .with_target(true)
            .event_format(WithTraceIds {
                inner: tracing_subscriber::fmt::format().json(),
                dispatch: Arc::clone(cell),
            })
            .with_writer(writer)
            .boxed(),
    };
    tracing_subscriber::registry()
        .with(fmt)
        .with(tracing_opentelemetry::layer().with_tracer(tracer))
        .with(filter)
}

/// JSON event format that adds `trace_id` and `span_id` of the current span, when there is one.
struct WithTraceIds<F> {
    inner: F,
    dispatch: DispatchCell,
}

impl<F> WithTraceIds<F> {
    fn ids<S, N>(&self, ctx: &FmtContext<'_, S, N>) -> Option<(String, String)>
    where
        S: tracing::Subscriber + for<'a> LookupSpan<'a>,
        N: for<'a> FormatFields<'a> + 'static,
    {
        let span = ctx.lookup_current()?;
        let dispatch = self.dispatch.get()?.upgrade()?;
        let cx = tracing_opentelemetry::get_otel_context(&span.id(), &dispatch)?;
        let otel_span = cx.span();
        let sc = otel_span.span_context();
        sc.is_valid()
            .then(|| (sc.trace_id().to_string(), sc.span_id().to_string()))
    }
}

impl<S, N, F> FormatEvent<S, N> for WithTraceIds<F>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
    F: FormatEvent<S, N>,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        let Some((trace_id, span_id)) = self.ids(ctx) else {
            return self.inner.format_event(ctx, writer, event);
        };
        let mut line = String::new();
        self.inner
            .format_event(ctx, Writer::new(&mut line), event)?;
        // The inner formatter writes one JSON object and a newline: add two keys before `}`.
        match line.trim_end().strip_suffix('}') {
            Some(body) => {
                writeln!(
                    writer,
                    "{body},\"trace_id\":\"{trace_id}\",\"span_id\":\"{span_id}\"}}"
                )
            }
            None => writer.write_str(&line),
        }
    }
}

/// Reads W3C trace context (`traceparent`, `tracestate`) from request headers.
pub fn extract_context(headers: &HeaderMap) -> opentelemetry::Context {
    TraceContextPropagator::new().extract(&HeaderExtractor(headers))
}

/// Makes `span` a child of the trace in `headers`, if they carry a valid `traceparent`.
/// Without one, or without trace export, the span is left unchanged.
pub fn set_parent_from_headers(span: &tracing::Span, headers: &HeaderMap) {
    let cx = extract_context(headers);
    if cx.span().span_context().is_valid() {
        // Fails only if no OpenTelemetry layer is installed; then there is nothing to join.
        let _ = span.set_parent(cx);
    }
}

struct HeaderExtractor<'a>(&'a HeaderMap);

impl Extractor for HeaderExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|v| v.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(axum::http::HeaderName::as_str).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use opentelemetry::trace::{SpanId, TraceId};
    use opentelemetry_sdk::trace::InMemorySpanExporter;

    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    const PARENT: &str = "00f067aa0ba902b7";

    fn headers(traceparent: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("traceparent", HeaderValue::from_str(traceparent).unwrap());
        h
    }

    #[test]
    fn traceparent_is_parsed() {
        let cx = extract_context(&headers(&format!("00-{TRACE}-{PARENT}-01")));
        let sc = cx.span().span_context().clone();
        assert!(sc.is_valid() && sc.is_remote() && sc.is_sampled());
        assert_eq!(sc.trace_id(), TraceId::from_hex(TRACE).unwrap());
        assert_eq!(sc.span_id(), SpanId::from_hex(PARENT).unwrap());
    }

    #[test]
    fn bad_or_missing_traceparent_gives_no_parent() {
        for bad in [
            "",
            "garbage",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
        ] {
            let h = if bad.is_empty() {
                HeaderMap::new()
            } else {
                headers(bad)
            };
            assert!(
                !extract_context(&h).span().span_context().is_valid(),
                "{bad}"
            );
        }
    }

    #[test]
    fn span_joins_the_callers_trace() {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("rpc");
            set_parent_from_headers(&span, &headers(&format!("00-{TRACE}-{PARENT}-01")));
            let _entered = span.enter();
        });
        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(
            spans[0].span_context.trace_id(),
            TraceId::from_hex(TRACE).unwrap()
        );
        assert_eq!(spans[0].parent_span_id, SpanId::from_hex(PARENT).unwrap());
    }

    #[derive(Clone, Default)]
    struct Buf(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Buf {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'w> tracing_subscriber::fmt::MakeWriter<'w> for Buf {
        type Writer = Buf;
        fn make_writer(&'w self) -> Buf {
            self.clone()
        }
    }

    #[test]
    fn json_logs_carry_trace_and_span_ids() {
        let provider = build_provider(None, &TelemetryConfig::default(), "test");
        let buf = Buf::default();
        let cell = DispatchCell::default();
        let dispatch = Dispatch::new(subscriber(
            LogFormat::Json,
            provider.tracer("test"),
            &cell,
            buf.clone(),
        ));
        cell.set(dispatch.downgrade()).unwrap();
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!("outside any span");
            let span = tracing::info_span!("rpc");
            set_parent_from_headers(&span, &headers(&format!("00-{TRACE}-{PARENT}-01")));
            let _entered = span.enter();
            tracing::info!(answer = 42, "inside");
        });
        let out = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<serde_json::Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "{out}");
        assert!(lines[0].get("trace_id").is_none());
        assert_eq!(lines[1]["trace_id"], TRACE);
        assert_eq!(lines[1]["span_id"].as_str().unwrap().len(), 16);
        assert_ne!(lines[1]["span_id"], PARENT, "the span has its own id");
        assert_eq!(lines[1]["fields"]["answer"], 42);
    }

    #[test]
    fn endpoint_resolution() {
        let none = TelemetryConfig::default();
        assert_eq!(resolve_endpoint(&none, None), None, "off by default");
        assert_eq!(resolve_endpoint(&none, Some("")), None);
        assert_eq!(
            resolve_endpoint(&none, Some("http://collector:4318")),
            Some(Endpoint::FromEnv)
        );
        let cfg = TelemetryConfig {
            otlp_endpoint: Some("http://localhost:4318/".into()),
            ..TelemetryConfig::default()
        };
        assert_eq!(
            resolve_endpoint(&cfg, Some("http://other:4318")),
            Some(Endpoint::Url("http://localhost:4318/v1/traces".into())),
            "the config file wins over the environment"
        );
    }

    #[test]
    fn config_parses() {
        let cfg: TelemetryConfig =
            toml::from_str("otlp_endpoint = \"http://localhost:4318\"\nsample_ratio = 0.25\n")
                .unwrap();
        assert_eq!(cfg.sample_ratio, 0.25);
        assert!(toml::from_str::<TelemetryConfig>("unknown = 1").is_err());
    }
}
