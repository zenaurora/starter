use super::{Control, core_error};
use concord_proto::{ApiError, types::*};
use std::time::Duration;

fn budget(millis: u64) -> Result<Duration, ApiError> {
    if !(1..=8000).contains(&millis) {
        return Err(ApiError::invalid_field("timeout", "invalid probe timeout"));
    }
    Ok(Duration::from_millis(millis))
}

impl Control {
    pub(super) async fn probe_timing(&self, p: TimingParams) -> Result<TimingReport, ApiError> {
        self.require_initialized()?;
        let report = self
            .engine
            .measure_timing(&p.proxy, &p.url, p.unified, budget(p.timeout)?)
            .await
            .map_err(core_error)?;
        let (reuse_status, reuse_micros) = report.second.unzip();
        Ok(TimingReport {
            phases: report
                .phases
                .into_iter()
                .map(|(stage, us)| (stage.into(), us))
                .collect(),
            status: report.status,
            failed: report.failed.map(String::from),
            timed_out: report.timed_out,
            reuse: report.reuse.map(String::from),
            reuse_status,
            reuse_micros,
        })
    }

    pub(super) async fn probe_tcp(&self, p: TcpProbeParams) -> Result<TcpReport, ApiError> {
        self.require_initialized()?;
        let (dns, connect) = self
            .engine
            .measure_tcp(&p.proxy, budget(p.timeout)?)
            .await
            .map_err(core_error)?;
        Ok(TcpReport { dns, connect })
    }

    pub(super) async fn probe_udp(&self, p: UdpProbeParams) -> Result<UdpReport, ApiError> {
        self.require_initialized()?;
        let server = p
            .server
            .parse()
            .map_err(|_| ApiError::invalid_field("server", "invalid probe address"))?;
        let millis = self
            .engine
            .measure_udp(&p.proxy, server, budget(p.timeout)?)
            .await
            .map_err(core_error)?;
        Ok(UdpReport { millis })
    }

    pub(super) async fn probe_bandwidth(
        &self,
        p: BandwidthParams,
    ) -> Result<BandwidthReport, ApiError> {
        self.require_initialized()?;
        let (down, up) = self
            .engine
            .measure_bandwidth(&p.proxy, &p.origin)
            .await
            .map_err(core_error)?;
        Ok(BandwidthReport { down, up })
    }
}
