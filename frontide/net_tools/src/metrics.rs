use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use frontide_net_runtime::RuntimeStats;
use frontide_net_server::runtime::AuthorityStats;

/// Simple Prometheus-compatible metrics exporter for `frontide-net-tools`.
pub struct MetricsSink {
    file: File,
}

impl MetricsSink {
    /// Creates a new sink writing to `path`, truncating existing content.
    pub fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = File::create(path)?;
        Ok(Self { file })
    }

    /// Records client-side runtime stats (window and credit occupancy).
    pub fn record_client_stats(&mut self, session_id: u32, stats: &RuntimeStats) -> io::Result<()> {
        let labels = vec![
            ("role", "client".to_string()),
            ("session", session_id.to_string()),
        ];
        self.write_metric("frontide_nsnm_ack_high", &labels, stats.ack_high)?;
        self.write_metric("frontide_nsnm_send_high", &labels, stats.send_high)?;
        self.write_metric("frontide_nsnm_recv_high", &labels, stats.recv_high)?;
        self.write_metric(
            "frontide_nsnm_credit_in_flight",
            &labels,
            stats.credit_in_flight,
        )?;
        let window = stats
            .recv_high
            .saturating_sub(stats.ack_high)
            .saturating_add(1);
        self.write_metric("frontide_nsnm_window_occupancy", &labels, window)?;
        Ok(())
    }

    /// Records whether the client handshake completed.
    pub fn record_client_ready(&mut self, session_id: u32, ready: bool) -> io::Result<()> {
        let labels = vec![
            ("role", "client".to_string()),
            ("session", session_id.to_string()),
        ];
        self.write_metric("frontide_nsnm_client_ready", &labels, u8::from(ready))?;
        Ok(())
    }

    /// Records aggregated stats emitted by the authority runtime.
    pub fn record_authority_stats(&mut self, stats: &AuthorityStats) -> io::Result<()> {
        let labels = vec![("role", "authority".to_string())];
        self.write_metric("frontide_nsnm_progress_tick", &labels, stats.progress_tick)?;
        self.write_metric("frontide_nsnm_window_min", &labels, stats.window_min)?;
        self.write_metric("frontide_nsnm_window_max", &labels, stats.window_max)?;
        self.write_metric(
            "frontide_nsnm_ready_sessions",
            &labels,
            stats.ready_sessions as f64,
        )?;
        self.write_metric(
            "frontide_nsnm_session_count",
            &labels,
            stats.session_count as f64,
        )?;
        self.write_metric(
            "frontide_nsnm_resend_queue_depth",
            &labels,
            stats.resend_queue_depth as f64,
        )?;
        Ok(())
    }

    /// Records an arbitrary scalar metric.
    pub fn record_scalar(
        &mut self,
        name: &str,
        labels: &[(&str, String)],
        value: impl Into<f64>,
    ) -> io::Result<()> {
        self.write_metric(name, labels, value.into())
    }

    fn write_metric(
        &mut self,
        name: &str,
        labels: &[(&str, String)],
        value: impl Into<f64>,
    ) -> io::Result<()> {
        let ts_ms = current_timestamp_ms();
        write!(self.file, "{name}")?;
        if !labels.is_empty() {
            write!(self.file, "{{")?;
            for (idx, (key, value)) in labels.iter().enumerate() {
                if idx > 0 {
                    write!(self.file, ",")?;
                }
                write!(self.file, r#"{key}="{value}""#)?;
            }
            write!(self.file, "}}")?;
        }
        writeln!(self.file, " {} {}", value.into(), ts_ms)?;
        Ok(())
    }
}

fn current_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}
