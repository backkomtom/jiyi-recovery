//! 按窗口管理动效。时间仍用于任务计时、提示过期等逻辑，静态模式只跳过插值和动画重绘。

use egui::{style::ScrollAnimation, Context, Id};
use std::time::{Duration, Instant};

/// 在首帧绘制前判定资源；之后只在界面需要绘制时采样，不为检测本身唤醒窗口。
pub struct MotionPolicy {
    disabled: bool,
    throttled: bool,
    next_sample: Instant,
    load_per_core: Option<f64>,
}

impl MotionPolicy {
    pub fn new(live: bool) -> Self {
        let flag = |name| {
            std::env::var(name).is_ok_and(|value| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "on" | "yes"
                )
            })
        };
        let disabled = live
            || flag("JIYI_REDUCE_MOTION")
            || flag("LIBGL_ALWAYS_SOFTWARE")
            || ["GALLIUM_DRIVER", "MESA_LOADER_DRIVER_OVERRIDE"]
                .iter()
                .any(|key| std::env::var(key).is_ok_and(|name| software_renderer(&name)));
        Self {
            disabled,
            throttled: false,
            next_sample: Instant::now(),
            load_per_core: None,
        }
    }

    /// 同时识别驱动自行回退的软件渲染路径。仅由 eframe 创建窗口时调用。
    pub(crate) fn check_renderer(&mut self, gl: Option<&eframe::glow::Context>) {
        use eframe::glow::{HasContext, RENDERER};
        if let Some(gl) = gl {
            // SAFETY: eframe 在创建回调期间已将该 GL 上下文绑定到当前线程。
            let renderer = unsafe { gl.get_parameter_string(RENDERER) };
            self.disabled |= software_renderer(&renderer);
        }
    }

    pub fn begin_frame(&mut self, ctx: &Context, available: Option<u64>) {
        let now = Instant::now();
        if !self.disabled && now >= self.next_sample {
            self.load_per_core = cpu_load_per_core();
            self.next_sample = now + Duration::from_secs(1);
        }
        let allow_motion = !self.disabled
            && !jiyi_app::low_memory()
            && enough_resources(available, self.load_per_core, self.throttled);
        self.throttled = !allow_motion;
        if enabled(ctx) != allow_motion {
            // 丢弃切换前的悬停状态，资源恢复时从当前控件状态开始。
            ctx.clear_animations();
            ctx.style_mut(|style| {
                style.animation_time = if allow_motion { 1.0 / 12.0 } else { 0.0 };
                style.scroll_animation = if allow_motion {
                    ScrollAnimation::default()
                } else {
                    ScrollAnimation::none()
                };
            });
        }
    }
}

fn software_renderer(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "llvmpipe",
        "softpipe",
        "swrast",
        "software",
        "swiftshader",
        "lavapipe",
    ]
    .iter()
    .any(|s| name.contains(s))
}

fn cpu_load_per_core() -> Option<f64> {
    let cores = std::thread::available_parallelism().ok()?.get();
    if cores < 2 {
        return None;
    }
    #[cfg(target_os = "linux")]
    let load = linux_load(&std::fs::read_to_string("/proc/loadavg").ok()?)?;
    #[cfg(not(target_os = "linux"))]
    let load = {
        let mut average = 0.0;
        // SAFETY: 提供一个可写的 double，且只请求一项负载数据。
        if unsafe { libc::getloadavg(&mut average, 1) } != 1 {
            return None;
        }
        average
    };
    Some(load / cores as f64)
}

#[cfg(any(target_os = "linux", test))]
fn linux_load(line: &str) -> Option<f64> {
    let mut fields = line.split_ascii_whitespace();
    let average: f64 = fields.next()?.parse().ok()?;
    let runnable: u32 = fields.nth(2)?.split_once('/')?.0.parse().ok()?;
    // 同时覆盖突发负载和持续高负载。当前读取 loadavg 的线程也计入了运行队列。
    Some(average.max(f64::from(runnable.saturating_sub(1))))
}

fn enough_resources(free: Option<u64>, load: Option<f64>, recovering: bool) -> bool {
    // 恢复动画使用较宽的余量，避免在临界值附近反复切换。
    let (min_mib, max_load) = if recovering { (768, 0.70) } else { (512, 0.85) };
    free.is_some_and(|n| n >= min_mib * jiyi_app::MIB) && load.is_some_and(|n| n < max_load)
}

pub fn enabled(ctx: &Context) -> bool {
    ctx.style().animation_time > 0.0
}

/// 任务活动段与进度条高光共用一次往返约 2.86 秒的轨迹。
pub(crate) fn activity_phase(time: f64) -> f32 {
    (0.5 - 0.5 * (time * 2.2).cos()) as f32
}

/// 指定时长的 egui 动效会绕过 Style::animation_time，静态时直接返回目标值。
pub fn animate_bool(
    ctx: &Context,
    id: Id,
    target: bool,
    duration: f32,
    easing: fn(f32) -> f32,
) -> f32 {
    if enabled(ctx) {
        ctx.animate_bool_with_time_and_easing(id, target, duration, easing)
    } else {
        f32::from(target)
    }
}

fn fraction(age: f64, duration: f64) -> f32 {
    if age < 0.0 {
        0.0
    } else if duration <= 0.0 {
        1.0
    } else {
        (age / duration).min(1.0) as f32
    }
}

pub fn progress(ctx: &Context, age: f64, duration: f64) -> f32 {
    fraction(age, if enabled(ctx) { duration } else { 0.0 })
}

/// 三次缓出：进入动画的默认曲线，起步快、收尾柔和。
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// 五次缓出：用于弹层与面板进入，收尾更轻。
pub fn ease_out_quint(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(5)
}

/// 三次缓入缓出：用于指示条滑动等对称运动。
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// 轻微回弹：用于勾选框与徽标的“落定”瞬间。
pub fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    1.0 + C3 * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2)
}

#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 基于上下文时间的补间。`from`/`to` 均为标量，`value` 按缓出曲线插值。
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    pub from: f32,
    pub to: f32,
    pub start: f64,
    pub dur: f32,
    pub easing: fn(f32) -> f32,
}

impl Tween {
    pub fn new(value: f32, now: f64) -> Self {
        Self {
            from: value,
            to: value,
            start: now,
            dur: 0.25,
            easing: ease_out_cubic,
        }
    }
    /// 在 `now` 时刻开始向 `target` 过渡。若目标与当前一致或正在途中，则保留起点。
    pub fn set(&mut self, target: f32, now: f64, dur: f32) {
        let current = self.value(now);
        if (target - self.to).abs() < f32::EPSILON {
            return;
        }
        self.from = current;
        self.to = target;
        self.start = now;
        self.dur = dur.max(0.001);
    }
    pub fn set_with(&mut self, target: f32, now: f64, dur: f32, easing: fn(f32) -> f32) {
        let current = self.value(now);
        if (target - self.to).abs() < f32::EPSILON {
            return;
        }
        self.from = current;
        self.to = target;
        self.start = now;
        self.dur = dur.max(0.001);
        self.easing = easing;
    }
    pub fn settle_if_reduced(&mut self, ctx: &Context) {
        if !enabled(ctx) {
            self.dur = 0.0;
        }
    }
    pub fn raw(&self, now: f64) -> f32 {
        fraction(now - self.start, self.dur as f64)
    }
    pub fn value(&self, now: f64) -> f32 {
        let t = self.raw(now);
        lerp(self.from, self.to, (self.easing)(t))
    }
    /// 是否仍在动画中（用于按需请求重绘）。
    pub fn active(&self, now: f64) -> bool {
        self.raw(now) < 1.0 && (self.from - self.to).abs() > f32::EPSILON
    }
}

/// 在一段持续时间内的 0..1 进度（用于页面切换、弹层入场）。
#[derive(Clone, Copy, Debug)]
pub struct Transition {
    pub start: f64,
    pub dur: f32,
    pub easing: fn(f32) -> f32,
}

impl Transition {
    pub fn start(now: f64, dur: f32) -> Self {
        Self {
            start: now,
            dur,
            easing: ease_out_quint,
        }
    }
    pub fn settle_if_reduced(&mut self, ctx: &Context) {
        if !enabled(ctx) {
            self.dur = 0.0;
        }
    }
    pub fn raw(&self, now: f64) -> f32 {
        fraction(now - self.start, self.dur as f64)
    }
    pub fn progress(&self, now: f64) -> f32 {
        (self.easing)(self.raw(now))
    }
    pub fn active(&self, now: f64) -> bool {
        self.raw(now) < 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiyi_app::MIB;

    #[test]
    fn linux_load_includes_spikes_and_sustained_pressure() {
        assert_eq!(linux_load("0.51 0.4 0.3 6/871 503"), Some(5.0));
        assert_eq!(linux_load("1.75 0.4 0.3 1/871 503"), Some(1.75));
        assert_eq!(linux_load("0.51 0.4 0.3"), None);
        assert!(software_renderer("llvmpipe (LLVM 15.0.6, 256 bits)"));
        assert!(software_renderer("Software Rasterizer"));
        assert!(!software_renderer("Mesa Intel(R) UHD Graphics"));
    }

    #[test]
    fn unavailable_or_constrained_resources_suppress_motion_from_first_frame() {
        assert!(!enough_resources(None, Some(0.1), false));
        assert!(!enough_resources(Some(2048 * MIB), None, false));
        assert!(!enough_resources(Some(511 * MIB), Some(0.1), false));
        assert!(!enough_resources(Some(512 * MIB), Some(0.85), false));
        assert!(enough_resources(Some(512 * MIB), Some(0.84), false));
        let ctx = Context::default();
        let mut policy = MotionPolicy::new(true);
        policy.begin_frame(&ctx, Some(2048 * MIB));
        assert!(!enabled(&ctx));
        assert_eq!(ctx.style().scroll_animation, ScrollAnimation::none());
        assert_eq!(progress(&ctx, -0.01, 0.2), 0.0);
        assert_eq!(progress(&ctx, 0.0, 0.2), 1.0);
        let id = Id::new("hover");
        assert_eq!(animate_bool(&ctx, id, false, 0.2, ease_out_cubic), 0.0);
        assert_eq!(animate_bool(&ctx, id, true, 0.2, ease_out_cubic), 1.0);
    }

    #[test]
    fn pressure_finishes_in_flight_transitions_and_recovery_has_headroom() {
        let ctx = Context::default();
        let mut policy = MotionPolicy {
            disabled: false,
            throttled: false,
            next_sample: Instant::now() + Duration::from_secs(60),
            load_per_core: Some(0.4),
        };
        policy.begin_frame(&ctx, Some(1024 * MIB));
        assert!(enabled(&ctx));
        let mut tween = Tween::new(0.0, 0.0);
        tween.set(1.0, 0.0, 0.3);
        let mut transition = Transition::start(0.0, 0.3);
        assert!(tween.active(0.1) && transition.active(0.1));
        policy.begin_frame(&ctx, Some(300 * MIB));
        tween.settle_if_reduced(&ctx);
        transition.settle_if_reduced(&ctx);
        assert_eq!(tween.value(0.1), 1.0);
        assert_eq!(transition.progress(0.1), 1.0);
        policy.begin_frame(&ctx, Some(700 * MIB));
        assert!(!enabled(&ctx));
        policy.load_per_core = Some(0.72);
        policy.begin_frame(&ctx, Some(1024 * MIB));
        assert!(!enabled(&ctx));
        policy.load_per_core = Some(0.6);
        policy.begin_frame(&ctx, Some(1024 * MIB));
        assert!(enabled(&ctx));
        assert!(!tween.active(0.2) && !transition.active(0.2));
        tween.set(0.0, 0.2, 0.3);
        assert!(tween.active(0.2));
    }
}
