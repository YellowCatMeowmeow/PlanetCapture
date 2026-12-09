mod analysis;
mod ascom;
mod auto_exposure;
mod autofocus;
mod avi;
mod calibration;
mod camera;
mod capture;
mod diagnostics;
mod display_tone;
mod driver;
mod ffmpeg_camera;
mod fits;
mod frame;
mod guiding_controller;
mod live_stack;
mod mosaic;
mod multi_camera;
mod naming;
mod network_policy;
mod observing_assistant;
mod phd2;
mod plate_solver;
#[cfg(windows)]
mod playerone_camera;
#[cfg(windows)]
mod playerone_filter_wheel;
mod preview_image;
mod profile;
mod qhy;
mod raw_bayer_balance;
mod safety;
mod scheduler;
mod scientific_tools;
mod sequence;
mod sequence_run;
mod ser;
mod ser_recovery;
mod session;
mod settings;
mod simulator;
mod storage;
mod surface_catalog;
mod surface_guide;
mod target_catalog;
#[cfg(windows)]
mod touptek;
#[cfg(windows)]
mod zwo;

pub use analysis::{AnalysisError, FrameAnalysis, analyze_frame};
pub use ascom::{
    AscomAxisRate, AscomAxisRateSnapshot, AscomClient, AscomDeviceType, AscomDriverInfo,
    AscomError, AscomResult, AscomWorker, AscomWorkerEvent, ComValue, registered_drivers,
};
pub use auto_exposure::{
    AutoExposureError, AutoExposureResult, AutoExposureSettings, calculate_auto_exposure,
};
pub use autofocus::{
    AdaptiveFocusDecision, AutofocusResult, FocusCurveModel, FocusMetricGoal, FocusSample,
    compensated_focus_position, focus_verification_acceptable, plan_adaptive_focus,
    solve_autofocus,
};
pub use avi::{AviError, AviInfo, AviReadError, AviReader, AviWriter};
pub use calibration::{PreviewCalibration, detect_hot_pixels, subtract_reference};
pub use camera::{
    CameraCapabilities, CameraControlDescriptor, CameraControlValue, CameraDriverInfo,
    CameraSettings, CaptureStats, IntegerRange, Roi,
};
pub use capture::{
    CaptureEngine, CaptureLimits, CaptureMarker, CaptureQualityRecord, RecordingStopReason,
    RecordingSummary, recording_start_time_ticks, recording_ticks_now,
};
pub use diagnostics::{DiagnosticsError, redacted_path, write_diagnostics_json};
pub use display_tone::{DisplayColorMode, DisplayTone};
pub use driver::{CameraDriver, CameraDriverError, CameraDriverStatistics, FrameSink};
pub use ffmpeg_camera::FfmpegCameraDriver;
pub use fits::{FitsError, FitsSequenceMetadata, FitsSequenceWriter};
pub use frame::{BayerPattern, Frame, FrameDescriptor, FrameError, PixelFormat};
pub use guiding_controller::{
    GuideAxisCorrection, GuideCorrection, GuideDirection, GuideDriftPath, GuideDriftPattern,
    GuideMeasurement, GuidingController, GuidingControllerError, GuidingSettings,
    project_guide_displacement,
};
pub use live_stack::{LiveStack, LiveStackMode};
pub use mosaic::{
    MosaicAxisObservation, MosaicPulseAxis, MosaicRateRange, MosaicRegistrationHint, MosaicTile,
    MosaicTranslationRegistration, mosaic_may_use_axis_motion, mosaic_supported_axis_rate,
    plan_elliptical_mosaic, plan_mosaic, register_mosaic_translation,
};
pub use multi_camera::{CameraTimingSeries, MultiCameraSyncSummary, analyze_multi_camera_timing};
pub use naming::{
    FILE_NAME_TOKENS, FileNamingSettings, NamingContext, OutputCaptureFormat, PlannedCapture,
    TokenInfo,
};
pub use network_policy::{
    NetworkEndpoint, NetworkEndpointValidation, NetworkPolicyError, ReconnectPolicy,
    reconnect_delay, should_retry_network_failure, validate_network_endpoint,
};
pub use observing_assistant::{
    CaptureLinkAssessment, CaptureLinkLimit, CaptureQualitySummary, DerotationPlan,
    FlatExposureAdvice, FlatExposureState, PlanetaryCapturePlan, PreviewStabilizationSettings,
    PreviewStabilizationSnapshot, PreviewStabilizer, RecommendedRoi, SamplingCalculation,
    SeeingTriggerController, SeeingTriggerDecision, SeeingTriggerSettings, SeeingTriggerSnapshot,
    SolarSystemTarget, TargetDriftSnapshot, TargetDriftTracker, advise_flat_exposure,
    assess_capture_link, calculate_sampling, plan_planetary_capture, plan_planetary_derotation,
    recommend_tracking_roi, summarize_capture_quality,
};
pub use phd2::{Phd2Error, Phd2Event, Phd2Result, Phd2Snapshot, Phd2Worker, SettlePhase};
pub use plate_solver::{
    PlateImagePoint, PlateImageTranslation, PlateSkyCoordinate, PlateSolveRequest,
    PlateSolveResult, PlateSolverKind, PlateSolverProcess, build_plate_solver_process,
    detect_external_mount_motion, estimate_plate_image_translation, parse_astap_result,
    parse_plate_solve3_result, project_equatorial_to_image,
    propagate_plate_solution_by_mount_delta, unproject_image_to_equatorial,
};
#[cfg(windows)]
pub use playerone_camera::PlayerOneDriver;
#[cfg(windows)]
pub use playerone_filter_wheel::{
    PlayerOneFilterSlot, PlayerOneFilterWheel, PlayerOneFilterWheelInfo, PlayerOneWheelError,
    PlayerOneWheelState,
};
pub use preview_image::frame_to_rgb_image;
pub use profile::{
    CaptureLimitKind, CaptureProfile, CaptureProfileError, CaptureProfileValidation,
};
pub use qhy::QhyDriver;
pub use raw_bayer_balance::{
    RawBayerBalance, RawBayerStatistics, apply_raw_bayer_balance, is_neutral_raw_bayer_balance,
    measure_raw_bayer_channels, recommend_raw_black_balance, recommend_raw_white_balance,
};
pub use safety::{
    MeridianFlipMismatch, SafetyAction, SafetyInterlock, SafetyLevel, SafetyObservation,
    SafetySnapshot, evaluate_meridian_flip_mismatch,
};
pub use scheduler::{
    ObservationConstraints, ObservationSample, ObservationScheduleSettings, ScheduleDecision,
    ScheduleEvaluation, evaluate_observation_window,
};
pub use scientific_tools::{
    AnnularSymmetryMeasurement, AtmosphericDispersionCalculation, BrightTransientDetector,
    BrightTransientResult, BrightTransientSettings, DetectedPointSource, DiskRadialProfile,
    IntensityProfile, IntensityProfileSettings, LunarOrientationResult, ObjectGeometryCalculation,
    PointSourceSettings, SensorCharacterization, SpectralLineMeasurement, SpectralScanPlan,
    SpectralScanPoint, SpectralScanSettings, SpectrumAccumulator, SpectrumAxis,
    SpectrumExtractionSettings, SpectrumPeak, SpectrumProfile, analyze_annular_symmetry,
    analyze_disk_radial_profile, analyze_spectral_line, calculate_atmospheric_dispersion,
    calculate_object_geometry, calculate_sensor_characterization,
    celestial_pole_position_angle_degrees, detect_point_sources, estimate_lunar_orientation,
    extract_intensity_profile, extract_spectrum, plan_spectral_scan,
};
pub use sequence::{
    MAXIMUM_DURATION_MILLISECONDS, MAXIMUM_SCRIPT_BYTES, MAXIMUM_SEQUENCE_STEPS, SequenceAction,
    SequenceCheckpoint, SequenceEngine, SequenceExecutor, SequencePlan, SequenceResult,
    SequenceResumePoint, SequenceStep, normalize_sequence_resume_point, parse_sequence_script,
    sequence_flow_destination,
};
pub use sequence_run::{
    SEQUENCE_RUN_SCHEMA_VERSION, SequenceRunError, SequenceRunManifest, sequence_script_sha256,
};
pub use ser::{SerColorId, SerError, SerFormat, SerMetadata, SerWriter};
pub use ser_recovery::{
    SerByteOrderRepairResult, SerFileInspection, SerRepairResult, inspect_ser_file,
    mark_ser_pixels_little_endian, repair_incomplete_ser_file,
};
pub use session::{SessionManifest, SessionManifestError};
pub use settings::{
    AppSettings, AscomInstanceSelection, CaptureDefaults, DeviceProfile, PreviewStreamSettings,
    SettingsError, TelescopeProfile, default_settings_path,
};
pub use simulator::SimulatorSettings;
pub use storage::{
    StorageBenchmarkResult, StoragePreflightResult, benchmark_capture_storage,
    estimate_buffer_seconds, inspect_capture_target,
};
pub use surface_catalog::{
    LunarFeatureMarker, LunarFeatureRecord, ProjectedBodyPoint, SolarFeatureMarker,
    localized_lunar_type_name, lunar_features, lunar_ranking_weight, lunar_type_color,
    project_body_coordinate, project_solar_features, select_visible_lunar_features,
};
pub use surface_guide::{
    GuideRect, SurfaceGuideMatch, SurfaceGuideReference, lock_surface_guide, match_surface_guide,
};
pub use target_catalog::{
    MountTarget, find_mount_target, mount_target_catalog, parse_horizons_coordinates,
};
#[cfg(windows)]
pub use touptek::ToupTekDriver;
#[cfg(windows)]
pub use zwo::ZwoDriver;
