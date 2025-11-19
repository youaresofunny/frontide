use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

use bevy::{
    app::AppExit,
    ecs::schedule::common_conditions::{on_event, resource_exists},
    log::warn,
    prelude::*,
};
use frontide_core::{FixedCoreSet, FixedSimSchedule, SimTick};

const DEFAULT_TRACE_CAPACITY: usize = 4096;

pub struct FrontideTelemetryPlugin {
    window: usize,
    capture_trace: bool,
    trace_capacity: usize,
}

impl Default for FrontideTelemetryPlugin {
    fn default() -> Self {
        Self {
            window: 120,
            capture_trace: false,
            trace_capacity: DEFAULT_TRACE_CAPACITY,
        }
    }
}

impl FrontideTelemetryPlugin {
    pub fn with_window(mut self, window: usize) -> Self {
        self.window = window.max(1);
        self
    }

    pub fn with_trace(mut self, enabled: bool) -> Self {
        self.capture_trace = enabled;
        self
    }

    pub fn trace_capacity(mut self, capacity: usize) -> Self {
        self.trace_capacity = capacity.max(1);
        self
    }
}

impl Plugin for FrontideTelemetryPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(TickMetrics::with_window(self.window));

        if self.capture_trace {
            app.insert_resource(TelemetryTrace::with_capacity(self.trace_capacity));
        }

        app.add_systems(
            FixedSimSchedule,
            collect_tick_metrics.in_set(FixedCoreSet::RecordTelemetry),
        );
    }
}

#[derive(Resource, Clone)]
pub struct TickMetrics {
    pub last_delta: f32,
    pub window_average: f32,
    pub window_min: f32,
    pub window_max: f32,
    history: VecDeque<f32>,
    window: usize,
}

impl TickMetrics {
    fn with_window(window: usize) -> Self {
        Self {
            last_delta: 0.0,
            window_average: 0.0,
            window_min: f32::MAX,
            window_max: 0.0,
            history: VecDeque::with_capacity(window),
            window,
        }
    }

    fn push_sample(&mut self, delta: f32) {
        self.last_delta = delta;
        if self.history.len() == self.window {
            self.history.pop_front();
        }
        self.history.push_back(delta);

        if !self.history.is_empty() {
            let mut min_value: f32 = f32::MAX;
            let mut max_value: f32 = f32::MIN;
            let mut sum: f32 = 0.0;
            for &value in &self.history {
                min_value = min_value.min(value);
                max_value = max_value.max(value);
                sum += value;
            }
            self.window_min = min_value;
            self.window_max = max_value;
            self.window_average = sum / self.history.len() as f32;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TickSample {
    pub tick: u64,
    pub delta_seconds: f32,
    pub window_average: f32,
    pub window_min: f32,
    pub window_max: f32,
}

#[derive(Clone, Debug)]
pub enum TraceEvent {
    Tick(TickSample),
    Counter { tick: u64, name: String, value: f64 },
}

#[derive(Resource, Clone)]
pub struct TelemetryTrace {
    events: VecDeque<TraceEvent>,
    capacity: usize,
}

impl TelemetryTrace {
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            events: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn record_tick(&mut self, sample: TickSample) {
        self.push_event(TraceEvent::Tick(sample));
    }

    pub fn record_counter(&mut self, tick: u64, name: impl Into<String>, value: f64) {
        self.push_event(TraceEvent::Counter {
            tick,
            name: name.into(),
            value,
        });
    }

    fn push_event(&mut self, event: TraceEvent) {
        if self.events.len() == self.capacity {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub fn iter(&self) -> impl Iterator<Item = &TraceEvent> {
        self.events.iter()
    }

    pub fn write_tick_csv<W: Write>(&self, mut writer: W) -> io::Result<()> {
        writeln!(writer, "tick,delta_ms,avg_ms,min_ms,max_ms")?;
        for event in &self.events {
            if let TraceEvent::Tick(sample) = event {
                writeln!(
                    writer,
                    "{},{:.4},{:.4},{:.4},{:.4}",
                    sample.tick,
                    sample.delta_seconds * 1000.0,
                    sample.window_average * 1000.0,
                    sample.window_min * 1000.0,
                    sample.window_max * 1000.0
                )?;
            }
        }
        Ok(())
    }

    pub fn write_chrome_trace<W: Write>(&self, mut writer: W) -> io::Result<()> {
        writer.write_all(br#"{"traceEvents":["#)?;
        let mut first = true;
        for event in &self.events {
            if !first {
                writer.write_all(b",")?;
            }
            first = false;
            match event {
                TraceEvent::Tick(sample) => {
                    let ts_us = sample.tick as f64 * 1000.0;
                    let dur_us = (sample.delta_seconds as f64) * 1_000_000.0;
                    write!(
                        writer,
                        "{{\"name\":\"tick\",\"ph\":\"X\",\"ts\":{:.3},\"dur\":{:.3},\"args\":{{\"avg_ms\":{:.4},\"min_ms\":{:.4},\"max_ms\":{:.4}}}}}",
                        ts_us,
                        dur_us,
                        sample.window_average * 1000.0,
                        sample.window_min * 1000.0,
                        sample.window_max * 1000.0
                    )?;
                }
                TraceEvent::Counter { tick, name, value } => {
                    write!(
                        writer,
                        "{{\"name\":\"{}\",\"ph\":\"C\",\"ts\":{:.3},\"args\":{{\"value\":{}}}}}",
                        escape_json(name),
                        *tick as f64 * 1000.0,
                        value
                    )?;
                }
            }
        }
        writer.write_all(b"],\"displayTimeUnit\":\"ms\"}")?;
        Ok(())
    }
}

fn escape_json(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn collect_tick_metrics(
    time_fixed: Res<Time<Fixed>>,
    tick: Option<Res<SimTick>>,
    mut metrics: ResMut<TickMetrics>,
    mut trace: Option<ResMut<TelemetryTrace>>,
) {
    let delta = time_fixed.delta_seconds();
    metrics.push_sample(delta);
    if let Some(trace) = trace.as_mut() {
        let sample = TickSample {
            tick: tick.map(|t| t.0).unwrap_or_default(),
            delta_seconds: delta,
            window_average: metrics.window_average,
            window_min: metrics.window_min,
            window_max: metrics.window_max,
        };
        trace.record_tick(sample);
    }
}

#[derive(Resource, Default, Clone)]
pub struct TelemetryExportConfig {
    pub csv_path: Option<PathBuf>,
    pub chrome_trace_path: Option<PathBuf>,
}

pub struct TelemetryExportPlugin;

impl Plugin for TelemetryExportPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TelemetryExportConfig>().add_systems(
            PostUpdate,
            flush_trace_on_exit
                .run_if(resource_exists::<TelemetryTrace>)
                .run_if(on_event::<AppExit>()),
        );
    }
}

fn flush_trace_on_exit(
    mut exit_events: EventReader<AppExit>,
    config: Res<TelemetryExportConfig>,
    trace: Res<TelemetryTrace>,
) {
    let mut triggered = false;
    for _ in exit_events.read() {
        triggered = true;
    }
    if !triggered {
        return;
    }

    if let Some(path) = config.csv_path.as_ref() {
        if let Err(err) = write_csv_to_path(path, &trace) {
            warn!("failed to write telemetry CSV to {:?}: {}", path, err);
        }
    }
    if let Some(path) = config.chrome_trace_path.as_ref() {
        if let Err(err) = write_trace_to_path(path, &trace) {
            warn!("failed to write telemetry trace to {:?}: {}", path, err);
        }
    }
}

fn write_csv_to_path(path: &Path, trace: &TelemetryTrace) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut file = File::create(path)?;
    trace.write_tick_csv(&mut file)
}

fn write_trace_to_path(path: &Path, trace: &TelemetryTrace) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut file = File::create(path)?;
    trace.write_chrome_trace(&mut file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_trace_caps_events() {
        let mut trace = TelemetryTrace::with_capacity(2);
        trace.record_tick(TickSample {
            tick: 0,
            delta_seconds: 0.01,
            window_average: 0.01,
            window_min: 0.01,
            window_max: 0.01,
        });
        trace.record_tick(TickSample {
            tick: 1,
            delta_seconds: 0.02,
            window_average: 0.015,
            window_min: 0.01,
            window_max: 0.02,
        });
        trace.record_tick(TickSample {
            tick: 2,
            delta_seconds: 0.03,
            window_average: 0.02,
            window_min: 0.01,
            window_max: 0.03,
        });

        let ticks: Vec<_> = trace
            .iter()
            .filter_map(|event| match event {
                TraceEvent::Tick(sample) => Some(sample.tick),
                _ => None,
            })
            .collect();
        assert_eq!(ticks, vec![1, 2]);
    }

    #[test]
    fn telemetry_trace_writes_csv() {
        let mut trace = TelemetryTrace::with_capacity(4);
        trace.record_tick(TickSample {
            tick: 42,
            delta_seconds: 0.016,
            window_average: 0.017,
            window_min: 0.015,
            window_max: 0.019,
        });

        let mut buffer = Vec::new();
        trace.write_tick_csv(&mut buffer).unwrap();
        let output = String::from_utf8(buffer).unwrap();

        assert!(
            output.contains("tick,delta_ms,avg_ms,min_ms,max_ms"),
            "csv header missing"
        );
        assert!(
            output.contains("42,16.0000,17.0000,15.0000,19.0000"),
            "csv payload missing"
        );
    }

    #[test]
    fn telemetry_trace_writes_chrome_trace() {
        let mut trace = TelemetryTrace::with_capacity(2);
        trace.record_tick(TickSample {
            tick: 7,
            delta_seconds: 0.012,
            window_average: 0.02,
            window_min: 0.012,
            window_max: 0.025,
        });
        trace.record_counter(7, "entity_count", 128.0);

        let mut buffer = Vec::new();
        trace.write_chrome_trace(&mut buffer).unwrap();
        let output = String::from_utf8(buffer).unwrap();

        assert!(
            output.contains("\"name\":\"tick\""),
            "tick event missing from trace"
        );
        assert!(
            output.contains("\"name\":\"entity_count\""),
            "counter event missing from trace"
        );
    }
}
