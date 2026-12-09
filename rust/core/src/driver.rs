use crate::camera::{
    CameraCapabilities, CameraControlDescriptor, CameraControlValue, CameraDriverInfo,
    CameraSettings,
};
use crate::frame::Frame;
use crossbeam_channel::Sender;
use std::sync::Arc;

pub type FrameSink = Sender<Arc<Frame>>;

#[derive(Debug, Clone, Default)]
pub struct CameraDriverStatistics {
    pub frames_dropped_by_driver: u64,
    pub frames_dropped_by_sdk: u64,
    pub last_error: String,
}

pub trait CameraDriver: Send {
    fn info(&self) -> CameraDriverInfo;
    fn enumerate(&self) -> Vec<CameraDriverInfo>;
    fn connect(&mut self, camera_id: &str) -> Result<(), CameraDriverError>;
    fn disconnect(&mut self);
    fn is_connected(&self) -> bool;
    fn capabilities(&self) -> CameraCapabilities;
    fn settings(&self) -> CameraSettings;
    fn apply_settings(
        &mut self,
        requested: &CameraSettings,
    ) -> Result<CameraSettings, CameraDriverError>;
    fn start_streaming(&mut self, sink: FrameSink) -> Result<(), CameraDriverError>;
    fn stop_streaming(&mut self);
    fn is_streaming(&self) -> bool;
    fn statistics(&self) -> CameraDriverStatistics;

    fn camera_controls(&self) -> Vec<CameraControlDescriptor> {
        Vec::new()
    }

    fn camera_control(&self, id: i32) -> Result<CameraControlValue, CameraDriverError> {
        Err(CameraDriverError(format!(
            "camera control {id} is unavailable"
        )))
    }

    fn set_camera_control(
        &mut self,
        id: i32,
        value: i64,
        automatic: bool,
    ) -> Result<CameraControlValue, CameraDriverError> {
        let _ = (id, value, automatic);
        Err(CameraDriverError(
            "camera controls are unsupported".to_owned(),
        ))
    }

    fn set_frame_buffer_budget_bytes(&mut self, _bytes: usize) {}

    fn frame_buffer_budget_bytes(&self) -> usize {
        0
    }
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct CameraDriverError(pub String);
