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
    CADisplayLink, PresentThreadLink, frame_rate_range, paces_presents, shown_at,
};
use gpui_renderer_metal::PresentPlan;
use gpui_scheduler::Instant;
use objc2::{
    rc::Retained,
    runtime::{AnyObject, ProtocolObject, Sel},
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, TryLockError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

/// A window's presents made on the present thread.
pub(crate) struct ShaderPresents {
    shared: Arc<Shared>,
    link: RefCell<Option<PresentThreadLink>>,
    /// How often GPUI wants presents, as its last frame said.
    cadence: Cell<FrameCadence>,
    /// Whether the window is shown, the only time its link runs.
    active: Cell<bool>,
    /// Whether the last frame left a plan.
    planned: Cell<bool>,
    /// Whether all that moved in the last frame was on its plan.
    whole: Cell<bool>,
}

/// How many refreshes the present thread leaves to a frame the main thread is
/// making. What moves goes on past that, from the last frame's plan, so a slow
/// layout does not stop it.
const PATIENCE: u32 = 2;

/// What a window's link reads on the present thread.
struct Shared {
    /// GPUI asked the main thread for a frame, and it is still to be drawn.
    wanted: AtomicBool,
    /// The refreshes since the main thread began the frame it is making, from
    /// one; zero while it makes none.
    refreshes: AtomicU32,
    /// The last tick presented the plan, or the main thread left the next one
    /// to do so: it need not present what moves.
    presented: AtomicBool,
    /// The window's last frame drawn with shaders. The main thread holds it
    /// while it draws, so no older frame is presented after a newer one.
    plan: Mutex<Option<Arc<PresentPlan>>>,
    layer: Layer,
    /// Asks the main thread for a frame, from any thread.
    frame_requests: DispatchRetained<DispatchSource>,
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
                refreshes: AtomicU32::new(0),
                presented: AtomicBool::new(false),
                plan: Mutex::new(None),
                layer: Layer(layer),
                frame_requests,
            }),
            link: RefCell::new(None),
            cadence: Cell::new(FrameCadence::Idle),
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

    /// The main thread begins a frame, laying it out before it draws.
    pub(crate) fn begin_frame(&self) {
        self.shared.refreshes.store(1, Ordering::Relaxed);
    }

    /// The main thread's frame is over. Unless GPUI asked for another
    /// meanwhile (`asked`), the present thread presents what moves until it
    /// does. After a frame GPUI wanted, that is said for the next refresh
    /// already, where the plan can show it: the main thread may look before
    /// the present thread's tick, and would present as well.
    pub(crate) fn end_frame(&self, asked: bool) {
        self.shared.refreshes.store(0, Ordering::Relaxed);
        if asked {
            return;
        }
        let drawn = self.shared.wanted.swap(false, Ordering::Relaxed);
        let runs = self.active.get() && self.cadence.get() != FrameCadence::Idle;
        if drawn && runs && self.whole.get() {
            self.shared.presented.store(true, Ordering::Relaxed);
        }
    }

    /// How often GPUI wants presents after the frame just drawn: the link
    /// runs at that pace, and stops while nothing moves. A link a tick
    /// paused runs again even at an unchanged cadence: a frame asking for
    /// presents means something moves again.
    pub(crate) fn set_cadence(&self, cadence: FrameCadence) {
        let changed = self.cadence.replace(cadence) != cadence;
        self.apply_cadence(changed);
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
                    link.set_frame_rate_range(range);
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
    /// slow one or from rest the link runs at every refresh, so the present
    /// is not held back by the last cadence's rate.
    pub(crate) fn wake_for_present(&self) {
        if !self.active.get() {
            return;
        }
        let cadence = self.cadence.get();
        if paces_presents(cadence) {
            self.apply_cadence(false);
        } else {
            self.cadence.set(FrameCadence::EveryRefresh);
            self.apply_cadence(cadence != FrameCadence::EveryRefresh);
        }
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
        self.shared.refreshes.store(0, Ordering::Relaxed);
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
        match self.step(shown_at(link), CAMetalLayer::nextDrawable) {
            Tick::Pause => link.setPaused(true),
            Tick::Draw => self.frame_requests.merge_data(1),
            Tick::Leave | Tick::Presented | Tick::Wait => {}
        }
    }

    /// Whether the main thread is to draw this refresh: GPUI wants a frame,
    /// and it is not `PATIENCE` refreshes into making it.
    fn left_to_window(&self) -> bool {
        let refreshes = self
            .refreshes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |refreshes| {
                (refreshes > 0).then(|| refreshes.saturating_add(1))
            })
            .unwrap_or(0);
        self.wanted.load(Ordering::Relaxed) && refreshes <= PATIENCE
    }

    /// The plan, unless the main thread holds it. Never waits: the thread is
    /// shared by every window, so one drawing on the main thread must not
    /// hold up the rest.
    fn plan(&self) -> Option<MutexGuard<'_, Option<Arc<PresentPlan>>>> {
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
        let wanted = self.wanted.load(Ordering::Relaxed);
        if self.left_to_window() {
            return Tick::Leave;
        }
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
            if !wanted && self.wanted.load(Ordering::Relaxed) {
                return Tick::Leave;
            }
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
    use std::time::Duration;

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

    /// A scene of one shader, moved by `uniforms`.
    fn scene(uniforms: &Arc<gpui::ShaderUniforms>) -> gpui::Scene {
        let bounds = gpui::Bounds {
            origin: gpui::point(gpui::ScaledPixels(8.0), gpui::ScaledPixels(8.0)),
            size: gpui::size(gpui::ScaledPixels(16.0), gpui::ScaledPixels(16.0)),
        };
        let mut scene = gpui::Scene::default();
        scene.insert_primitive(gpui::PaintShader {
            order: 0,
            bounds,
            content_mask: gpui::ContentMask { bounds },
            program: &PROGRAM,
            uniforms: uniforms.clone(),
            image: None,
            group: None,
            group_inset: Default::default(),
        });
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
        assert!(presents.presented() && presents.planned());
        presents.replace_plan(|| None);
        assert!(!presents.presented() && !presents.planned());
    }

    // The refresh after a frame the main thread drew is the present thread's,
    // whichever of them looks first, and a frame that takes the main thread
    // several refreshes stops nothing that moves.
    #[test]
    fn what_moves_goes_on_around_the_frames_the_main_thread_draws() {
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
        let mut frame = |cadence, asked| {
            presents.wake();
            presents.begin_frame();
            presents.replace_plan(|| {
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
        frame(FrameCadence::EveryRefresh, true);
        assert!(!presents.presented(), "GPUI wants another frame");
        frame(FrameCadence::EveryRefresh, false);
        assert!(presents.presented(), "before the tick that does so");
        assert_eq!(tick(), Tick::Presented);

        presents.wake();
        assert_eq!(
            [tick(), tick(), tick()],
            [Tick::Leave, Tick::Leave, Tick::Leave],
            "a frame held back by a limit holds back what moves"
        );
        presents.begin_frame();
        assert_eq!(
            [tick(), tick(), tick(), tick()],
            [Tick::Leave, Tick::Leave, Tick::Presented, Tick::Presented],
            "one being laid out does so for two refreshes"
        );
        assert!(!presents.presented(), "the frame is still the window's");

        presents.stop();
        frame(FrameCadence::EveryRefresh, false);
        assert!(!presents.presented(), "a hidden window's link is stopped");
        presents.start();
        frame(FrameCadence::Idle, false);
        assert!(!presents.presented(), "as is one with nothing moving");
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
