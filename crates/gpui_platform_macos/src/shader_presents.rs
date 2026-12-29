//! Presents of a window's moving shaders, made off the main thread.
//!
//! While GPUI asks for no frame and only shaders move, a window's last frame
//! is presented again from its present plan on the present thread, at each
//! tick of a `CADisplayLink` there, and the main thread sleeps. The view's own
//! link, on the main thread, draws every frame GPUI asks for. A tick the plan
//! cannot show (the window resized, a layer group moving) asks the main
//! thread for a frame instead.

use dispatch2::{
    _dispatch_source_type_data_add, DispatchObject, DispatchQueue, DispatchRetained, DispatchSource,
};
use gpui::FrameCadence;
use gpui_platform_apple::display_link::{
    CADisplayLink, PRESENT_PACE, PresentThreadLink, frame_rate_range, paces_presents, shown_at,
};
use gpui_renderer_metal::PresentPlan;
use gpui_scheduler::Instant;
use objc2::{
    rc::Retained,
    runtime::{AnyObject, ProtocolObject, Sel},
};
use objc2_quartz_core::{CAFrameRateRange, CAMetalDrawable, CAMetalLayer};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// A window's presents made on the present thread.
pub(crate) struct ShaderPresents {
    shared: Arc<Shared>,
    link: RefCell<Option<PresentThreadLink>>,
    /// How often GPUI wants presents, as its last frame said.
    cadence: Cell<FrameCadence>,
    /// The link was sped up past the cadence for a present asked for with no
    /// frame drawn, since GPUI's last frame.
    raised: Cell<bool>,
    /// Whether the window is shown, the only time its link runs.
    active: Cell<bool>,
    /// Whether the last frame left a plan.
    planned: Cell<bool>,
    /// Whether all that moved in the last frame was on its plan.
    whole: Cell<bool>,
}

/// What a window's link reads on the present thread.
struct Shared {
    /// GPUI asked the main thread for a frame, and it is still to be drawn.
    wanted: AtomicBool,
    /// The last tick presented the plan, or the main thread left the next one
    /// to do so: it need not present what moves.
    presented: AtomicBool,
    /// The window's last frame drawn with shaders. The main thread holds it
    /// while it draws, so no older frame is presented after a newer one.
    plan: Mutex<Option<Arc<PresentPlan>>>,
    layer: Layer,
    /// The link's pace since it was sped up for a present asked for with no
    /// frame drawn. Set and taken on the present thread alone.
    raised: Mutex<Option<Raised>>,
    /// Asks the main thread for a frame, from any thread.
    frame_requests: DispatchRetained<DispatchSource>,
}

/// A link sped up from a slow pace, or from rest, for a present asked for with
/// no frame drawn. Once those are made it keeps the pace of the shaders that
/// move, which a write may have started, until GPUI's next frame says one.
struct Raised {
    /// The pace it was sped up to, the fastest the window's limits allow.
    fastest: FrameCadence,
    /// The pace it runs at.
    pace: FrameCadence,
    /// When it was sped up, or last presented since.
    presented: Instant,
}

impl Raised {
    fn to(fastest: FrameCadence, at: Instant) -> Self {
        Self {
            fastest,
            pace: fastest,
            presented: at,
        }
    }

    /// The rates to run at from `at`, if they change, where no present has
    /// been due for `PRESENT_PACE` and the plan's shaders ask for one each
    /// `interval`.
    fn settle(&mut self, interval: Duration, at: Instant) -> Option<CAFrameRateRange> {
        if at.saturating_duration_since(self.presented) < PRESENT_PACE {
            return None;
        }
        let pace = FrameCadence::every(match self.fastest {
            FrameCadence::Paced(limit) => interval.max(limit),
            FrameCadence::EveryRefresh | FrameCadence::Idle => interval,
        });
        if std::mem::replace(&mut self.pace, pace) == pace {
            return None;
        }
        frame_rate_range(pace)
    }
}

struct Layer(Retained<CAMetalLayer>);

// SAFETY: the present thread calls only `nextDrawable` and `drawableSize` on
// the layer, which Metal allows from any thread, as rendering on a background
// thread does.
unsafe impl Send for Layer {}
// SAFETY: as for `Send`.
unsafe impl Sync for Layer {}

impl ShaderPresents {
    /// Presents into `layer` once a link is attached. A tick the plan cannot
    /// show calls `callback(data)` on the main queue, to draw a frame.
    pub(crate) fn new(
        layer: Retained<CAMetalLayer>,
        data: *mut c_void,
        callback: extern "C" fn(*mut c_void),
    ) -> Self {
        // SAFETY: the source is resumed before it can be dropped, as a
        // suspended dispatch source must never be (#50875), and its context
        // is cancelled with the window (`close`).
        let frame_requests = unsafe {
            let source = DispatchSource::new(
                &raw const _dispatch_source_type_data_add as *mut _,
                0,
                0,
                Some(DispatchQueue::main()),
            );
            source.set_context(data);
            source.set_event_handler_f(callback);
            source.resume();
            source
        };
        Self {
            shared: Arc::new(Shared {
                wanted: AtomicBool::new(true),
                presented: AtomicBool::new(false),
                plan: Mutex::new(None),
                layer: Layer(layer),
                raised: Mutex::new(None),
                frame_requests,
            }),
            link: RefCell::new(None),
            cadence: Cell::new(FrameCadence::Idle),
            raised: Cell::new(false),
            active: Cell::new(false),
            planned: Cell::new(false),
            whole: Cell::new(false),
        }
    }

    /// The window is shown: its link runs while shaders move.
    pub(crate) fn start(&self) {
        self.active.set(true);
        self.apply_cadence(true);
    }

    /// The window is hidden: its link stops until it is shown again.
    pub(crate) fn stop(&self) {
        self.active.set(false);
        self.leave_to_window();
        if let Some(link) = self.link.borrow().as_ref() {
            link.set_paused(true);
        }
    }

    /// Whether the last tick presented what moves, and this refresh's does:
    /// a frame GPUI asked for is the main thread's.
    pub(crate) fn presented(&self) -> bool {
        self.shared.presented.load(Ordering::Relaxed) && !self.shared.wanted.load(Ordering::Relaxed)
    }

    /// Whether the last frame left a plan to present from. Without one
    /// (nothing on it moves, it holds a native view, or it could not be
    /// drawn) what moves is the main thread's to present.
    pub(crate) fn planned(&self) -> bool {
        self.planned.get()
    }

    fn leave_to_window(&self) {
        self.shared.presented.store(false, Ordering::Relaxed);
    }

    /// Replaces the link with a new one from `create`, as the view's link is
    /// replaced when the window becomes visible. Does nothing once closed.
    pub(crate) fn rebuild(&self, create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>) {
        if self.link.borrow_mut().take().is_none() {
            return;
        }
        self.attach(create);
        self.apply_cadence(true);
    }

    /// Makes the window's link with `create(target, selector)`, paused until
    /// the window is shown and shaders move.
    pub(crate) fn attach(&self, create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>) {
        let shared = self.shared.clone();
        let link = PresentThreadLink::new(create, move |link| shared.tick(link));
        *self.link.borrow_mut() = Some(link);
    }

    /// The window closes: its link is gone, and the main queue's handler,
    /// whose context is the window's view, never runs again.
    pub(crate) fn close(&self) {
        self.active.set(false);
        self.link.borrow_mut().take();
        self.shared.frame_requests.cancel();
    }

    /// GPUI asked for a frame, which the main thread draws.
    pub(crate) fn wake(&self) {
        self.shared.wanted.store(true, Ordering::Relaxed);
    }

    /// The main thread's frame is over. Unless GPUI asked for another
    /// meanwhile (`asked`), the present thread presents what moves until it
    /// does. After a frame GPUI wanted, that is said for the next refresh
    /// already, where the plan can show it: the main thread may look before
    /// the present thread's tick, and would present as well.
    pub(crate) fn end_frame(&self, asked: bool) {
        if asked {
            return;
        }
        if self.shared.wanted.swap(false, Ordering::Relaxed) {
            let runs = self.active.get() && self.cadence.get() != FrameCadence::Idle;
            self.shared
                .presented
                .store(runs && self.whole.get(), Ordering::Relaxed);
        }
    }

    /// How often GPUI wants presents after the frame just drawn: the link
    /// runs at that pace, and stops while nothing moves. A link a tick
    /// paused runs again even at an unchanged cadence: a frame asking for
    /// presents means something moves again.
    pub(crate) fn set_cadence(&self, cadence: FrameCadence) {
        let changed = self.cadence.replace(cadence) != cadence;
        self.apply_cadence(changed || self.raised.get());
    }

    /// Runs the link at the cadence's pace, its rate range set again only
    /// when `changed`, or stops it while nothing moves or the window is not
    /// shown.
    fn apply_cadence(&self, changed: bool) {
        let link = self.link.borrow();
        let Some(link) = link.as_ref() else {
            return;
        };
        match frame_rate_range(self.cadence.get()) {
            Some(range) if self.active.get() => {
                if changed {
                    self.raised.set(false);
                    let shared = self.shared.clone();
                    link.perform(move |link| {
                        shared.raised().take();
                        link.setPreferredFrameRateRange(range);
                    });
                }
                link.set_paused(false);
            }
            _ => {
                self.leave_to_window();
                link.set_paused(true);
            }
        }
    }

    /// A shader asks to be shown with no frame drawn: the link runs, if the
    /// window is shown, and presents it. A quick enough pace is kept; from a
    /// slow one or from rest the link runs at `fastest`, so the present is
    /// not held back by the last cadence's rate, and slows by itself after.
    pub(crate) fn wake_for_present(&self, fastest: FrameCadence) {
        if !self.active.get() {
            return;
        }
        let link = self.link.borrow();
        let Some(link) = link.as_ref() else {
            return;
        };
        let cadence = self.cadence.get();
        let keeps = cadence == FrameCadence::EveryRefresh || paces_presents(cadence);
        if !keeps && let Some(range) = frame_rate_range(fastest) {
            self.raised.set(true);
            let shared = self.shared.clone();
            link.perform(move |link| {
                *shared.raised() = Some(Raised::to(fastest, Instant::now()));
                link.setPreferredFrameRateRange(range);
            });
        }
        link.set_paused(false);
    }

    /// Runs `draw` and presents from the plan it leaves. The plan is held
    /// meanwhile, so the present thread never presents an older frame after
    /// the one drawn.
    pub(crate) fn replace_plan(&self, draw: impl FnOnce() -> Option<Arc<PresentPlan>>) {
        let mut plan = self
            .shared
            .plan
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *plan = draw();
        self.planned.set(plan.is_some());
        self.whole
            .set(plan.as_ref().is_some_and(|plan| plan.whole(Instant::now())));
        if plan.is_none() {
            self.leave_to_window();
        }
    }

    pub(crate) fn debug_state(&self) -> serde_json::Value {
        serde_json::json!({
            "attached": self.link.borrow().is_some(),
            "active": self.active.get(),
            "paused": self.link.borrow().as_ref().map(PresentThreadLink::is_paused),
            "cadence": format!("{:?}", self.cadence.get()),
        })
    }
}

impl Drop for ShaderPresents {
    fn drop(&mut self) {
        self.close();
    }
}

/// What a tick of the present thread's link does.
#[derive(Debug, PartialEq, Eq)]
enum Tick {
    /// The main thread draws this refresh, or is drawing now.
    Leave,
    /// The plan was presented here.
    Presented,
    /// Nothing shown has changed: the drawable is not taken.
    Wait,
    /// Nothing moves: the link stops until asked again.
    Pause,
    /// The plan cannot show this present: the main thread draws it.
    Draw,
}

impl Shared {
    fn tick(&self, link: &CADisplayLink) {
        let at = shown_at(link);
        let tick = self.step(at, CAMetalLayer::nextDrawable);
        if let Some(pace) = self.settle(&tick, at) {
            link.setPreferredFrameRateRange(pace);
        }
        match tick {
            Tick::Pause => link.setPaused(true),
            Tick::Draw => self.frame_requests.merge_data(1),
            Tick::Leave | Tick::Presented | Tick::Wait => {}
        }
    }

    /// After `tick`, for the present at `at`: the rates the link slows to, if
    /// it was sped up for presents that are now made.
    fn settle(&self, tick: &Tick, at: Instant) -> Option<CAFrameRateRange> {
        let mut raised = self.raised();
        let raised = raised.as_mut()?;
        match tick {
            Tick::Presented => {
                raised.presented = at;
                None
            }
            Tick::Wait => {
                let interval = self.plan()?.as_ref()?.shader_cadence(at)?;
                raised.settle(interval, at)
            }
            // The link stops, or the main thread's frame sets the pace.
            Tick::Pause | Tick::Leave | Tick::Draw => None,
        }
    }

    fn raised(&self) -> MutexGuard<'_, Option<Raised>> {
        self.raised.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The plan, unless the main thread holds it or wants the frame. Never
    /// waits: the thread is shared by every window, so one drawing on the
    /// main thread must not hold up the rest.
    fn plan(&self) -> Option<MutexGuard<'_, Option<Arc<PresentPlan>>>> {
        if self.wanted.load(Ordering::Relaxed) {
            return None;
        }
        match self.plan.try_lock() {
            Ok(plan) => Some(plan),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Presents the plan at `at`, if it can, and leaves word for the main
    /// thread of whether it did. `next` takes a drawable from the layer,
    /// waiting for one.
    fn step(
        &self,
        at: Instant,
        next: impl FnOnce(&CAMetalLayer) -> Option<Retained<ProtocolObject<dyn CAMetalDrawable>>>,
    ) -> Tick {
        let tick = self.present(at, next);
        if tick != Tick::Presented {
            self.presented.store(false, Ordering::Relaxed);
        }
        tick
    }

    fn present(
        &self,
        at: Instant,
        next: impl FnOnce(&CAMetalLayer) -> Option<Retained<ProtocolObject<dyn CAMetalDrawable>>>,
    ) -> Tick {
        let Some(plan) = self.plan().map(|plan| plan.clone()) else {
            return Tick::Leave;
        };
        let Some(plan) = plan else {
            return Tick::Pause;
        };
        // Before liveness: a write to a shader at rest is due to be shown,
        // though nothing on the plan is live.
        if plan.moving(at) {
            // Waited for without the plan: the main thread waits for the plan
            // with a drawable in hand, which may be the one this waits for.
            let Some(drawable) = next(&self.layer.0) else {
                return Tick::Draw;
            };
            // Held for the present, so none of an older frame follows it.
            let last = self.plan();
            let Some(last) = last.as_ref().and_then(|last| last.as_ref()) else {
                return Tick::Leave;
            };
            // Shown no earlier than now, however long the drawable took.
            return if !Arc::ptr_eq(last, &plan) {
                Tick::Leave
            } else if plan.present(&drawable, at.max(Instant::now())) {
                // While the plan is held: a frame drawn after this one says
                // otherwise if it leaves none.
                self.presented.store(true, Ordering::Relaxed);
                Tick::Presented
            } else {
                Tick::Draw
            };
        }
        if !plan.live(at) {
            return Tick::Pause;
        }
        let size = self.layer.0.drawableSize();
        if plan.waiting(size.width as usize, size.height as usize, at) {
            Tick::Wait
        } else {
            Tick::Draw
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::Message;

    extern "C" fn no_frame(_: *mut c_void) {}

    static PROGRAM: gpui::ShaderProgram = gpui::ShaderProgram {
        name: "test-off-main",
        msl: r#"
float4 shade(float2 position, float2 size, float time, constant float *u, texture2d<float> image, float4 tile) {
    return float4(1.0, 0.0, 0.0, 1.0);
}
"#,
        wgsl: "",
        prepare: None,
    };

    fn shader(uniforms: &Arc<gpui::ShaderUniforms>) -> gpui::PaintShader {
        let bounds = gpui::Bounds {
            origin: gpui::point(gpui::ScaledPixels(8.0), gpui::ScaledPixels(8.0)),
            size: gpui::size(gpui::ScaledPixels(16.0), gpui::ScaledPixels(16.0)),
        };
        gpui::PaintShader {
            order: 0,
            bounds,
            content_mask: gpui::ContentMask { bounds },
            program: &PROGRAM,
            uniforms: uniforms.clone(),
            image: None,
            group: None,
            group_inset: Default::default(),
        }
    }

    /// A scene of one shader, moved by `uniforms`.
    fn scene(uniforms: &Arc<gpui::ShaderUniforms>) -> gpui::Scene {
        let mut scene = gpui::Scene::default();
        scene.insert_primitive(shader(uniforms));
        scene.finish();
        scene
    }

    // A tick waiting for a drawable leaves the plan to the main thread, which
    // draws with a drawable of its own in hand: were each to wait for the
    // other, both would stand still until the wait for the drawable gave up.
    // What the main thread did meanwhile is then not drawn over.
    #[test]
    fn a_tick_waiting_for_a_drawable_leaves_the_plan_to_the_main_thread() {
        let mut renderer =
            crate::renderer::MetalRenderer::new(Default::default(), false, false).unwrap();
        renderer.set_keeps_present_plan(true);
        renderer.update_drawable_size(gpui::size(gpui::DevicePixels(64), gpui::DevicePixels(64)));
        let layer = renderer
            .layer()
            .expect("a window renderer's layer")
            .retain();
        let presents = ShaderPresents::new(layer, std::ptr::null_mut(), no_frame);
        let uniforms = Arc::new(gpui::ShaderUniforms::new());
        uniforms.present_continuously();
        let mut draw = || {
            renderer.draw(&scene(&uniforms));
            renderer.present_plan()
        };
        presents.replace_plan(&mut draw);
        presents.end_frame(false);

        // `meanwhile` is what the main thread does as the tick waits.
        let tick = |meanwhile: &mut dyn FnMut()| {
            presents.shared.step(Instant::now(), |layer| {
                assert!(
                    presents.shared.plan.try_lock().is_ok(),
                    "the main thread waits for the plan"
                );
                meanwhile();
                layer.nextDrawable()
            })
        };
        assert!(!presents.presented());
        assert_eq!(tick(&mut || {}), Tick::Presented);
        assert!(presents.presented());
        assert_eq!(
            tick(&mut || presents.replace_plan(&mut draw)),
            Tick::Leave,
            "a newer frame was drawn"
        );
        assert!(!presents.presented());
        assert_eq!(tick(&mut || presents.wake()), Tick::Leave, "GPUI wants one");
        presents.end_frame(true);
        assert_eq!(tick(&mut || {}), Tick::Leave, "and another after it");
        presents.end_frame(false);
        assert_eq!(tick(&mut || {}), Tick::Presented);
        presents.wake();
        assert!(!presents.presented(), "the next refresh is the window's");
        presents.end_frame(false);
        assert_eq!(tick(&mut || {}), Tick::Presented);
        assert!(presents.presented() && presents.planned());
        presents.replace_plan(|| None);
        assert!(!presents.presented() && !presents.planned());
    }

    // The refresh after a frame the main thread drew is the present thread's,
    // whichever of them looks first, unless its link is stopped or the frame
    // is not one it can present.
    #[test]
    fn the_refresh_after_a_drawn_frame_is_the_present_threads() {
        let mut renderer =
            crate::renderer::MetalRenderer::new(Default::default(), false, false).unwrap();
        renderer.set_keeps_present_plan(true);
        renderer.update_drawable_size(gpui::size(gpui::DevicePixels(64), gpui::DevicePixels(64)));
        let layer = renderer
            .layer()
            .expect("a window renderer's layer")
            .retain();
        let presents = ShaderPresents::new(layer, std::ptr::null_mut(), no_frame);
        let uniforms = Arc::new(gpui::ShaderUniforms::new());
        uniforms.present_continuously();
        let mut frame = |cadence, asked, with_transaction| {
            presents.wake();
            presents.replace_plan(|| {
                renderer.set_presents_with_transaction(with_transaction);
                renderer.draw(&scene(&uniforms));
                renderer.present_plan()
            });
            presents.set_cadence(cadence);
            presents.end_frame(asked);
        };
        let tick = || {
            presents
                .shared
                .step(Instant::now(), CAMetalLayer::nextDrawable)
        };

        presents.start();
        frame(FrameCadence::EveryRefresh, true, false);
        assert!(!presents.presented(), "GPUI wants another frame");
        frame(FrameCadence::EveryRefresh, false, false);
        assert!(presents.presented(), "before the tick that does so");
        assert_eq!(tick(), Tick::Presented);

        frame(FrameCadence::EveryRefresh, false, true);
        assert!(!presents.presented(), "a transaction is the window's");
        frame(FrameCadence::EveryRefresh, false, false);
        presents.stop();
        frame(FrameCadence::EveryRefresh, false, false);
        assert!(!presents.presented(), "a hidden window's link is stopped");
        presents.start();
        frame(FrameCadence::Idle, false, false);
        assert!(!presents.presented(), "as is one with nothing moving");
    }

    // A write to a shader at rest in a layer group is the main thread's to
    // show, as it alone draws the group's texture, and it is told of it.
    #[test]
    fn a_write_in_a_layer_group_asks_the_main_thread_for_a_frame() {
        let mut renderer =
            crate::renderer::MetalRenderer::new(Default::default(), false, false).unwrap();
        renderer.set_keeps_present_plan(true);
        renderer.update_drawable_size(gpui::size(gpui::DevicePixels(64), gpui::DevicePixels(64)));
        let layer = renderer
            .layer()
            .expect("a window renderer's layer")
            .retain();
        let presents = ShaderPresents::new(layer, std::ptr::null_mut(), no_frame);
        let uniforms = Arc::new(gpui::ShaderUniforms::new());
        let mut scene = gpui::Scene::default();
        scene.push_group();
        scene.insert_primitive(shader(&uniforms));
        scene.pop_group(shader(&Default::default()));
        scene.finish();
        presents.replace_plan(|| {
            renderer.draw(&scene);
            renderer.present_plan()
        });
        presents.end_frame(false);
        let tick = || {
            presents
                .shared
                .step(Instant::now(), CAMetalLayer::nextDrawable)
        };

        assert_eq!(tick(), Tick::Pause, "all at rest");
        uniforms.set(0, 0.5);
        assert_eq!(tick(), Tick::Draw);
    }

    // A link sped up for a write slows by itself once writes have stopped, and
    // not between writes that follow each other. It slows to what the shaders
    // on the plan ask for then, which a write may have set moving, and no
    // further than the window's limits allow.
    #[test]
    fn a_link_sped_up_for_a_write_slows_to_the_shaders_pace_after() {
        let mut renderer =
            crate::renderer::MetalRenderer::new(Default::default(), false, false).unwrap();
        renderer.set_keeps_present_plan(true);
        renderer.update_drawable_size(gpui::size(gpui::DevicePixels(64), gpui::DevicePixels(64)));
        let presents = ShaderPresents::new(CAMetalLayer::new(), std::ptr::null_mut(), no_frame);
        let shared = &presents.shared;
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let paced = |millis| {
            let uniforms = Arc::new(gpui::ShaderUniforms::new());
            uniforms.set_present_interval(Duration::from_millis(millis));
            uniforms
        };
        let (slow, quick) = (paced(900), paced(100));
        slow.present_continuously();
        let mut scene = gpui::Scene::default();
        scene.insert_primitive(shader(&slow));
        scene.insert_primitive(shader(&quick));
        scene.finish();
        presents.replace_plan(|| {
            renderer.draw(&scene);
            renderer.present_plan()
        });
        presents.end_frame(false);
        // As the frame's present does, and later the one that shows a write.
        slow.take_present(start);
        quick.take_present(start);
        let rates = |millis| frame_rate_range(FrameCadence::Paced(Duration::from_millis(millis)));
        assert_eq!(shared.settle(&Tick::Wait, after(1000)), None, "not sped up");

        *shared.raised() = Some(Raised::to(FrameCadence::EveryRefresh, start));
        assert_eq!(shared.settle(&Tick::Presented, after(40)), None);
        assert_eq!(shared.settle(&Tick::Wait, after(48)), None);
        assert_eq!(shared.settle(&Tick::Presented, after(80)), None);
        assert_eq!(shared.settle(&Tick::Wait, after(120)), None);
        assert_eq!(shared.settle(&Tick::Leave, after(140)), None);
        assert_eq!(shared.settle(&Tick::Wait, after(140)), rates(900));
        assert_eq!(shared.settle(&Tick::Wait, after(148)), None, "as it is");

        quick.present_until(Some(after(400)));
        quick.take_present(after(150));
        assert_eq!(shared.settle(&Tick::Wait, after(160)), rates(100));
        *shared.raised() = Some(Raised::to(
            FrameCadence::Paced(Duration::from_millis(200)),
            after(200),
        ));
        assert_eq!(shared.settle(&Tick::Wait, after(260)), None, "the limit");
    }

    // The same from the ticks themselves: one shows the write and takes it, and
    // the first with nothing due `PRESENT_PACE` after that slows the link.
    #[test]
    fn a_link_slows_once_a_write_has_been_shown_for_a_while() {
        let mut renderer =
            crate::renderer::MetalRenderer::new(Default::default(), false, false).unwrap();
        renderer.set_keeps_present_plan(true);
        renderer.update_drawable_size(gpui::size(gpui::DevicePixels(64), gpui::DevicePixels(64)));
        let layer = renderer
            .layer()
            .expect("a window renderer's layer")
            .retain();
        let presents = ShaderPresents::new(layer, std::ptr::null_mut(), no_frame);
        let shared = &presents.shared;
        let uniforms = Arc::new(gpui::ShaderUniforms::new());
        uniforms.set_present_interval(Duration::from_secs(60));
        uniforms.present_continuously();
        presents.replace_plan(|| {
            renderer.draw(&scene(&uniforms));
            renderer.present_plan()
        });
        presents.end_frame(false);
        // As the frame's present does, so only the write is left to show.
        uniforms.take_present(Instant::now());
        let tick = |at| {
            let tick = shared.step(at, CAMetalLayer::nextDrawable);
            let rates = shared.settle(&tick, at);
            (tick, rates)
        };

        let start = Instant::now();
        *shared.raised() = Some(Raised::to(FrameCadence::EveryRefresh, start));
        uniforms.set(0, 0.5);
        assert_eq!(tick(start), (Tick::Presented, None));
        assert_eq!(tick(start + PRESENT_PACE / 2), (Tick::Wait, None));
        let slowest = frame_rate_range(FrameCadence::Paced(Duration::from_secs(60)));
        assert_eq!(tick(start + PRESENT_PACE), (Tick::Wait, slowest));
        assert_eq!(tick(start + PRESENT_PACE * 2), (Tick::Wait, None));
    }

    // A tick presents on the present thread only while GPUI wants no frame,
    // no frame is being drawn, and the window's last frame has a shader that
    // moves; it waits while nothing due has changed, stops the link while
    // nothing moves, and hands the rest to the main thread.
    #[test]
    fn a_tick_presents_off_the_main_thread_only_while_only_shaders_move() {
        let mut renderer =
            crate::renderer::MetalRenderer::new(Default::default(), false, false).unwrap();
        renderer.set_keeps_present_plan(true);
        renderer.update_drawable_size(gpui::size(gpui::DevicePixels(64), gpui::DevicePixels(64)));
        let layer = renderer
            .layer()
            .expect("a window renderer's layer")
            .retain();
        // No link: the test steps the ticks itself.
        let presents = ShaderPresents::new(layer, std::ptr::null_mut(), no_frame);
        let shared = presents.shared.clone();

        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Leave,
            "a new window wants its first frame"
        );
        presents.end_frame(false);
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Pause,
            "nothing drawn yet to present"
        );

        let uniforms = Arc::new(gpui::ShaderUniforms::new());
        let scene = scene(&uniforms);
        presents.replace_plan(|| {
            renderer.draw(&scene);
            renderer.present_plan()
        });
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Pause,
            "a shader at rest moves nothing"
        );
        uniforms.set(0, 0.5);
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Presented,
            "a write to a shader at rest is presented here"
        );
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Pause,
            "and once shown, it rests again"
        );

        uniforms.present_continuously();
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Presented,
            "a moving shader is presented here"
        );

        presents.wake();
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Leave,
            "a frame GPUI wants is the main thread's"
        );
        presents.end_frame(false);
        presents.replace_plan(|| {
            assert_eq!(
                shared.step(Instant::now(), CAMetalLayer::nextDrawable),
                Tick::Leave,
                "a tick while the window draws leaves it, unwaited"
            );
            renderer.present_plan()
        });
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Presented,
            "and the next is presented here"
        );

        uniforms.set_present_interval(Duration::from_secs(3600));
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Wait,
            "a paced shader short of its interval shows nothing new"
        );
        uniforms.set(0, 1.0);
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Presented,
            "a write to it is presented here at once"
        );

        renderer.update_drawable_size(gpui::size(gpui::DevicePixels(32), gpui::DevicePixels(32)));
        uniforms.set(0, 2.0);
        assert_eq!(
            shared.step(Instant::now(), CAMetalLayer::nextDrawable),
            Tick::Draw,
            "a plan drawn at another size is the main thread's to redraw"
        );
    }
}
