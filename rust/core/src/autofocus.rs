#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusMetricGoal {
    #[default]
    Maximize,
    Minimize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusCurveModel {
    #[default]
    Parabola,
    Hyperbola,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FocusSample {
    pub position: i32,
    pub metric: f64,
    pub uncertainty: f64,
}

#[derive(Debug, Clone, Default)]
pub struct AutofocusResult {
    pub valid: bool,
    pub best_position: i32,
    pub fitted_metric: f64,
    pub confidence: f64,
    pub curve_a: f64,
    pub curve_b: f64,
    pub curve_c: f64,
    pub model: FocusCurveModel,
    pub hyperbola_baseline: f64,
    pub hyperbola_amplitude: f64,
    pub hyperbola_center: f64,
    pub hyperbola_width: f64,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct AdaptiveFocusDecision {
    pub finished: bool,
    pub success: bool,
    pub next_position: i32,
    pub fit: AutofocusResult,
    pub message: String,
}

pub fn solve_autofocus(samples: &[FocusSample], goal: FocusMetricGoal) -> AutofocusResult {
    let mut result = AutofocusResult::default();
    if samples.len() < 5 {
        result.message = "Autofocus requires at least five samples".to_owned();
        return result;
    }
    let sign = if goal == FocusMetricGoal::Maximize {
        1.0
    } else {
        -1.0
    };
    let center = samples
        .iter()
        .map(|sample| f64::from(sample.position))
        .sum::<f64>()
        / samples.len() as f64;
    let scale = samples
        .iter()
        .map(|sample| (f64::from(sample.position) - center).abs())
        .fold(0.0_f64, f64::max);
    if scale < 1.0 {
        result.message = "Autofocus samples do not span distinct positions".to_owned();
        return result;
    }
    let mut sx = 0.0;
    let mut sx2 = 0.0;
    let mut sx3 = 0.0;
    let mut sx4 = 0.0;
    let mut sy = 0.0;
    let mut sxy = 0.0;
    let mut sx2y = 0.0;
    for sample in samples {
        if !sample.metric.is_finite() {
            result.message = "Autofocus metric is not finite".to_owned();
            return result;
        }
        let x = (f64::from(sample.position) - center) / scale;
        let y = sign * sample.metric;
        let x2 = x * x;
        sx += x;
        sx2 += x2;
        sx3 += x2 * x;
        sx4 += x2 * x2;
        sy += y;
        sxy += x * y;
        sx2y += x2 * y;
    }
    let mut matrix = [
        [sx4, sx3, sx2, sx2y],
        [sx3, sx2, sx, sxy],
        [sx2, sx, samples.len() as f64, sy],
    ];
    if !gaussian_eliminate_3(&mut matrix) {
        result.message = "Autofocus samples do not span a usable curve".to_owned();
        return result;
    }
    let a = matrix[0][3];
    let b = matrix[1][3];
    let c = matrix[2][3];
    if a >= -1e-12 {
        result.message = "Autofocus curve has no usable optimum".to_owned();
        return result;
    }
    let normalized_optimum = -b / (2.0 * a);
    let optimum = center + normalized_optimum * scale;
    let minimum = samples
        .iter()
        .min_by_key(|sample| sample.position)
        .expect("nonempty samples");
    let maximum = samples
        .iter()
        .max_by_key(|sample| sample.position)
        .expect("nonempty samples");
    if !(optimum > f64::from(minimum.position) && optimum < f64::from(maximum.position)) {
        result.message = "Autofocus optimum is outside the sampled interval".to_owned();
        return result;
    }
    let mean = sy / samples.len() as f64;
    let mut residual = 0.0;
    let mut total = 0.0;
    for sample in samples {
        let x = (f64::from(sample.position) - center) / scale;
        let y = sign * sample.metric;
        let fitted = a * x * x + b * x + c;
        residual += (y - fitted) * (y - fitted);
        total += (y - mean) * (y - mean);
    }
    result.valid = true;
    result.best_position = optimum.round() as i32;
    result.fitted_metric =
        sign * (a * normalized_optimum * normalized_optimum + b * normalized_optimum + c);
    result.curve_a = sign * a / (scale * scale);
    result.curve_b = sign * (b / scale - 2.0 * a * center / (scale * scale));
    result.curve_c = sign * (c - b * center / scale + a * center * center / (scale * scale));
    result.confidence = if total <= 1e-18 {
        1.0
    } else {
        (1.0 - residual / total).clamp(0.0, 1.0)
    };
    result.message = "Autofocus optimum fitted".to_owned();

    if samples.len() >= 7 && residual > 1e-12 {
        let low = (f64::from(minimum.position) - center) / scale;
        let high = (f64::from(maximum.position) - center) / scale;
        let mut best_residual = residual;
        let mut best = (0.0, 0.0, 0.0, 0.0);
        for center_index in 10..=190 {
            let candidate_center = low + (high - low) * f64::from(center_index) / 200.0;
            for width_index in 1..=64 {
                let width = f64::from(width_index) / 80.0;
                let mut sum_h = 0.0;
                let mut sum_h2 = 0.0;
                let mut sum_hy = 0.0;
                for sample in samples {
                    let x = (f64::from(sample.position) - center) / scale;
                    let h = (x - candidate_center).hypot(width);
                    sum_h += h;
                    sum_h2 += h * h;
                    sum_hy += h * sign * sample.metric;
                }
                let denominator = samples.len() as f64 * sum_h2 - sum_h * sum_h;
                if denominator <= 1e-18 {
                    continue;
                }
                let slope = (samples.len() as f64 * sum_hy - sum_h * sy) / denominator;
                if slope >= 0.0 {
                    continue;
                }
                let baseline = (sy - slope * sum_h) / samples.len() as f64;
                let mut squared_error = 0.0;
                for sample in samples {
                    let x = (f64::from(sample.position) - center) / scale;
                    let fitted = baseline + slope * (x - candidate_center).hypot(width);
                    let error = sign * sample.metric - fitted;
                    squared_error += error * error;
                }
                if squared_error < best_residual {
                    best_residual = squared_error;
                    best = (candidate_center, width, baseline, slope);
                }
            }
        }
        if best_residual < residual * 0.8 {
            let hyperbola_center = center + best.0 * scale;
            result.model = FocusCurveModel::Hyperbola;
            result.best_position = hyperbola_center.round() as i32;
            result.hyperbola_center = hyperbola_center;
            result.hyperbola_width = best.1 * scale;
            result.hyperbola_baseline = sign * best.2;
            result.hyperbola_amplitude = sign * best.3 / scale;
            result.fitted_metric =
                result.hyperbola_baseline + result.hyperbola_amplitude * result.hyperbola_width;
            result.confidence = if total <= 1e-18 {
                1.0
            } else {
                (1.0 - best_residual / total).clamp(0.0, 1.0)
            };
            result.message = "Autofocus hyperbolic optimum fitted".to_owned();
        }
    }
    result
}

pub fn plan_adaptive_focus(
    samples: &[FocusSample],
    start_position: i32,
    step: i32,
    goal: FocusMetricGoal,
    maximum_position: i32,
) -> AdaptiveFocusDecision {
    const SAFETY_MAXIMUM_MEASUREMENTS: usize = 25;
    const SAFETY_MAXIMUM_TRAVEL_STEPS: i64 = 16;
    let mut decision = AdaptiveFocusDecision::default();
    if step <= 0 || start_position < 0 || maximum_position < start_position {
        decision.finished = true;
        decision.message = "Invalid focuser scan bounds".to_owned();
        return decision;
    }
    let lower = (i64::from(start_position) - SAFETY_MAXIMUM_TRAVEL_STEPS * i64::from(step)).max(0);
    let upper = i64::from(maximum_position)
        .min(i64::from(start_position) + SAFETY_MAXIMUM_TRAVEL_STEPS * i64::from(step));
    let mut seen = std::collections::HashSet::new();
    for sample in samples {
        if !sample.metric.is_finite()
            || !sample.uncertainty.is_finite()
            || sample.uncertainty < 0.0
            || (i64::from(sample.position) - i64::from(start_position)).rem_euclid(i64::from(step))
                != 0
            || !seen.insert(sample.position)
        {
            decision.finished = true;
            decision.message = "Invalid or repeated focus measurement".to_owned();
            return decision;
        }
    }
    let mut offer = |proposed: i64| {
        if samples.len() >= SAFETY_MAXIMUM_MEASUREMENTS
            || proposed < lower
            || proposed > upper
            || seen.contains(&(proposed as i32))
        {
            false
        } else {
            decision.next_position = proposed as i32;
            true
        }
    };
    if samples.is_empty() {
        offer(i64::from(start_position));
        return decision;
    }
    if samples.len() == 1 {
        if offer(i64::from(start_position) + i64::from(step))
            || offer(i64::from(start_position) - i64::from(step))
        {
            return decision;
        }
        decision.finished = true;
        decision.message = "No travel available around the starting position".to_owned();
        return decision;
    }
    if samples.len() == 2 && offer(i64::from(start_position) - i64::from(step)) {
        return decision;
    }
    let mut ordered = samples.to_vec();
    ordered.sort_by_key(|sample| sample.position);
    let better = |left: &FocusSample, right: &FocusSample| {
        if goal == FocusMetricGoal::Maximize {
            left.metric > right.metric
        } else {
            left.metric < right.metric
        }
    };
    let best_index = ordered
        .iter()
        .enumerate()
        .max_by(|(_, left), (_, right)| {
            if better(left, right) {
                std::cmp::Ordering::Greater
            } else if better(right, left) {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .map_or(0, |(index, _)| index);
    let left_count = best_index;
    let right_count = ordered.len() - best_index - 1;
    const MINIMUM_SHOULDER_POINTS: usize = 4;
    if left_count >= MINIMUM_SHOULDER_POINTS && right_count >= MINIMUM_SHOULDER_POINTS {
        let best = ordered[best_index];
        let improvement = |shoulder: FocusSample| {
            if goal == FocusMetricGoal::Maximize {
                best.metric - shoulder.metric
            } else {
                shoulder.metric - best.metric
            }
        };
        let left_prominence = improvement(ordered[best_index - MINIMUM_SHOULDER_POINTS]);
        let right_prominence = improvement(ordered[best_index + MINIMUM_SHOULDER_POINTS]);
        let scatter = samples
            .iter()
            .map(|sample| sample.uncertainty)
            .fold(best.uncertainty, f64::max);
        let prominence_floor = (best.metric.abs() * 0.04).max(scatter * 4.0);
        if left_prominence > prominence_floor && right_prominence > prominence_floor {
            let local = &ordered
                [best_index - MINIMUM_SHOULDER_POINTS..=best_index + MINIMUM_SHOULDER_POINTS];
            decision.fit = solve_autofocus(local, goal);
        }
        if decision.fit.valid
            && decision.fit.confidence >= 0.85
            && i64::from(decision.fit.best_position).abs_diff(i64::from(best.position))
                <= (i64::from(step) * 2) as u64
        {
            decision.finished = true;
            decision.success = true;
            decision.message =
                "Extremum confirmed by four full-step samples on both sides".to_owned();
            return decision;
        }
        decision.finished = true;
        decision.message =
            "Curve is flat or noisy; increase scan step or improve image stability".to_owned();
        return decision;
    }
    if left_count < MINIMUM_SHOULDER_POINTS
        && offer(i64::from(ordered[0].position) - i64::from(step))
    {
        return decision;
    }
    if right_count < MINIMUM_SHOULDER_POINTS
        && offer(i64::from(ordered.last().unwrap().position) + i64::from(step))
    {
        return decision;
    }
    decision.finished = true;
    decision.message = if samples.len() >= SAFETY_MAXIMUM_MEASUREMENTS {
        "Adaptive scan reached its safety measurement limit".to_owned()
    } else {
        "No reliable bracketed extremum within focuser safety travel".to_owned()
    };
    decision
}

pub fn compensated_focus_position(
    reference_position: i32,
    reference_temperature: f64,
    current_temperature: f64,
    steps_per_degree: f64,
    filter_offset: i32,
) -> i32 {
    if !reference_temperature.is_finite()
        || !current_temperature.is_finite()
        || !steps_per_degree.is_finite()
    {
        return reference_position.saturating_add(filter_offset);
    }
    let correction = ((current_temperature - reference_temperature) * steps_per_degree).round();
    let value = i64::from(reference_position) + correction as i64 + i64::from(filter_offset);
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

pub fn focus_verification_acceptable(
    best_observed: FocusSample,
    measured_at_fit: f64,
    goal: FocusMetricGoal,
) -> bool {
    if !best_observed.metric.is_finite()
        || !best_observed.uncertainty.is_finite()
        || !measured_at_fit.is_finite()
        || measured_at_fit <= 0.0
    {
        return false;
    }
    let degradation = if goal == FocusMetricGoal::Maximize {
        best_observed.metric - measured_at_fit
    } else {
        measured_at_fit - best_observed.metric
    };
    degradation <= (best_observed.metric.abs() * 0.05).max(best_observed.uncertainty * 4.0)
}

fn gaussian_eliminate_3(matrix: &mut [[f64; 4]; 3]) -> bool {
    for column in 0..3 {
        let mut pivot = column;
        for row in column + 1..3 {
            if matrix[row][column].abs() > matrix[pivot][column].abs() {
                pivot = row;
            }
        }
        if matrix[pivot][column].abs() < 1e-18 {
            return false;
        }
        if pivot != column {
            matrix.swap(pivot, column);
        }
        let divisor = matrix[column][column];
        for value in matrix[column].iter_mut().skip(column) {
            *value /= divisor;
        }
        for row in 0..3 {
            if row == column {
                continue;
            }
            let factor = matrix[row][column];
            for cell in column..4 {
                matrix[row][cell] -= factor * matrix[column][cell];
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{
        FocusCurveModel, FocusMetricGoal, FocusSample, compensated_focus_position,
        focus_verification_acceptable, plan_adaptive_focus, solve_autofocus,
    };

    #[test]
    fn fits_parabolic_and_hyperbolic_focus_curves() {
        let samples: Vec<_> = (8..=12)
            .map(|position| {
                let position = position * 100;
                let delta = f64::from(position - 1_000);
                FocusSample {
                    position,
                    metric: 100.0 - delta * delta / 1_000.0,
                    ..Default::default()
                }
            })
            .collect();
        let fit = solve_autofocus(&samples, FocusMetricGoal::Maximize);
        assert!(fit.valid);
        assert_eq!(fit.best_position, 1_000);
        assert!(fit.confidence > 0.99);
        assert!((fit.curve_a + 0.001).abs() < 1e-9);

        let hyperbolic: Vec<_> = (7..=13)
            .map(|position| {
                let position = position * 100;
                FocusSample {
                    position,
                    metric: 20.0 + 0.025 * ((f64::from(position - 1_000)).hypot(80.0)),
                    ..Default::default()
                }
            })
            .collect();
        let fit = solve_autofocus(&hyperbolic, FocusMetricGoal::Minimize);
        assert!(fit.valid);
        assert_eq!(fit.model, FocusCurveModel::Hyperbola);
        assert!((fit.best_position - 1_000).abs() <= 2);
    }

    #[test]
    fn adaptive_scan_brackets_an_optimum_and_rejects_noise() {
        for (start, optimum, goal) in [
            (800, 1_000, FocusMetricGoal::Maximize),
            (1_200, 1_000, FocusMetricGoal::Maximize),
            (1_100, 1_000, FocusMetricGoal::Minimize),
        ] {
            let mut samples = Vec::new();
            let mut decision = Default::default();
            for _ in 0..25 {
                decision = plan_adaptive_focus(&samples, start, 40, goal, i32::MAX);
                if decision.finished {
                    break;
                }
                let distance = f64::from(decision.next_position - optimum);
                let value = 100.0 - distance * distance / 1_000.0;
                samples.push(FocusSample {
                    position: decision.next_position,
                    metric: if goal == FocusMetricGoal::Maximize {
                        value
                    } else {
                        -value
                    },
                    ..Default::default()
                });
            }
            assert!(decision.finished && decision.success);
            assert!((decision.fit.best_position - optimum).abs() <= 1);
            assert!(samples.len() >= 5 && samples.len() < 25);
        }
    }

    #[test]
    fn compensation_and_verification_follow_focuser_limits() {
        assert_eq!(compensated_focus_position(1_000, 10.0, 15.0, -4.0, 7), 987);
        assert!(!focus_verification_acceptable(
            FocusSample {
                position: 10_981,
                metric: 0.000_181_1,
                uncertainty: 0.000_001,
            },
            0.000_163_7,
            FocusMetricGoal::Maximize
        ));
        assert!(focus_verification_acceptable(
            FocusSample {
                position: 1_000,
                metric: 2.5,
                uncertainty: 0.1,
            },
            2.55,
            FocusMetricGoal::Minimize
        ));
    }
}
