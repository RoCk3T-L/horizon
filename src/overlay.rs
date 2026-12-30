//! The menu's picture over the presented frame.
//!
//! The layer draws its own interface inside its D3D12 frame; a mod has no such frame of its own, so this
//! hooks the swap chain the layer presents through and records the interface into it just before
//! `Present` runs:
//!
//! - DXGI factories all share one vtable: our own factory's slot for `CreateSwapChainForHwnd` is
//!   replaced, so the layer's swap chain is seen when it is made (the layer is Streamline's proxy or
//!   AMD's frame-generation wrapper over it: either way the real factory makes the real swap chain).
//! - `Present` (and `Present1`) of the swap chain's vtable are replaced: before the real present runs,
//!   the interface is drawn into the current back buffer, on the queue the swap chain presents with, so
//!   the draw is ordered after the frame's own work and before the present.
//!
//! Nothing here waits for the GPU: a small pool of (allocator, list) pairs, each reused only once its
//! fence has completed, keeps the present thread free (a wait there shows up as a regular hitch).
//!
//! Nothing is drawn while no layer is shown ([`crate::fui::shown`]).

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::Mutex;
#[cfg(feature = "debug")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(feature = "debug")]
use std::time::Instant;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{
    DXGI_CREATE_FACTORY_FLAGS, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FULLSCREEN_DESC, CreateDXGIFactory2,
    IDXGIFactory4, IDXGISwapChain3,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

/// `IDXGIFactory2::CreateSwapChainForHwnd`'s slot in the factory vtable.
const FACTORY_CREATE_SWAP_CHAIN: usize = 15;
/// `IDXGISwapChain::Present`'s slot.
const SWAP_PRESENT: usize = 8;
/// `IDXGISwapChain1::Present1`'s slot.
const SWAP_PRESENT1: usize = 22;
/// (allocator, list) pairs the draw rotates through; one is free again once its frame's fence completes.
const SLOTS: usize = 4;
/// Pairs may grow to this many when the GPU is behind (then, and only then, this present goes without a
/// draw). The interface keeps one ring list per pair, so the two counts are the same one.
const SLOTS_MOST: usize = crate::fui::TURNS;
/// Back buffers a swap chain keeps (their render target views are made once each): DXGI's most, so every
/// index a swap chain answers has a slot of its own.
const BUFFERS: usize = 16;

static ORIG_CREATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT1: AtomicUsize = AtomicUsize::new(0);
static STATE: Mutex<Option<Overlay>> = Mutex::new(None);
static COMPLAINED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// For the log's sake: when the last present came, and the worst gap since the last summary.
#[cfg(feature = "debug")]
static CLOCK: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
#[cfg(feature = "debug")]
static LAST_PRESENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "debug")]
static WORST_GAP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "debug")]
static SAID_GAP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The queue the swap chain was made with: its `CreateSwapChainForHwnd` call hands it over, and it is
/// the queue `Present` is ordered on (a swap chain does not always answer `GetDevice` with it).
static QUEUE: Mutex<Option<ID3D12CommandQueue>> = Mutex::new(None);

#[cfg(feature = "debug")]
fn now_ms() -> u64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Notes the gap since the last present: a regular one is what a stutter looks like from here, and the
/// log line says whether the interface was drawn over it.
#[cfg(feature = "debug")]
fn probe() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
    let now = now_ms();
    let last = LAST_PRESENT.swap(now, Ordering::Relaxed);
    if last == 0 {
        return;
    }
    let gap = now.saturating_sub(last);
    WORST_GAP.fetch_max(gap, Ordering::Relaxed);
    if gap >= 80 && now.saturating_sub(SAID_GAP.load(Ordering::Relaxed)) >= 1000 {
        SAID_GAP.store(now, Ordering::Relaxed);
        crate::say!("present gap: {gap} ms (interface {})", if crate::fui::shown() { "drawn" } else { "off" });
    }
}

/// Drawing can be left off by naming `HORIZON_NO_OVERLAY=1` (for telling the draw and the rest apart
/// when something stutters).
fn drawing_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var("HORIZON_NO_OVERLAY").is_ok_and(|v| !v.is_empty() && v.trim() != "0"))
}

/// Replaces the factory's create hook: the swap chain it makes is hooked in turn.
pub fn install() -> Result<(), String> {
    // SAFETY: object creation and a vtable slot of a live object; the slot's page is made writable
    // while it is written and put back as it was.
    unsafe {
        let factory: IDXGIFactory4 =
            CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(|e| format!("no DXGI factory: {e}"))?;
        let raw = factory.as_raw();
        let vtable = *(raw as *const *const usize);
        let old = patch_slot(vtable, FACTORY_CREATE_SWAP_CHAIN, create_swap_chain as *const () as usize);
        ORIG_CREATE.store(old, Ordering::Release);
        crate::say!(
            "overlay: DXGI factory's CreateSwapChainForHwnd hooked (was {old:#x}); drawing {}",
            if drawing_off() { "off (HORIZON_NO_OVERLAY)" } else { "on" }
        );
    }
    #[cfg(feature = "debug")]
    std::thread::spawn(beat);
    Ok(())
}

/// Writes `new` into a vtable slot, returning what was there. `vtable` is the object's vtable (the one
/// every object of its class shares).
unsafe fn patch_slot(vtable: *const usize, index: usize, new: usize) -> usize {
    // SAFETY: the caller names a slot of a live vtable.
    unsafe {
        let slot = vtable.add(index) as *mut usize;
        let old = *slot;
        if old == new {
            return old;
        }
        let mut was = 0u32;
        VirtualProtect(slot.cast(), size_of::<usize>(), PAGE_READWRITE, &mut was);
        *slot = new;
        let mut ignore = 0u32;
        VirtualProtect(slot.cast(), size_of::<usize>(), was, &mut ignore);
        old
    }
}

type CreateSwapChain = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *const DXGI_SWAP_CHAIN_DESC1,
    *const DXGI_SWAP_CHAIN_FULLSCREEN_DESC,
    *mut c_void,
    *mut *mut c_void,
) -> i32;

unsafe extern "system" fn create_swap_chain(
    this: *mut c_void,
    device: *mut c_void,
    hwnd: *mut c_void,
    desc: *const DXGI_SWAP_CHAIN_DESC1,
    fullscreen: *const DXGI_SWAP_CHAIN_FULLSCREEN_DESC,
    restrict: *mut c_void,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the layer's own arguments, passed on unchanged to the factory's own method.
    let original: CreateSwapChain = unsafe { std::mem::transmute(ORIG_CREATE.load(Ordering::Acquire)) };
    // The device argument is the queue the swap chain presents through: keep what it is.
    if !device.is_null() {
        // SAFETY: the caller passes the object it creates the swap chain with; `ManuallyDrop` leaves
        // its count alone while a counted reference is taken from it.
        unsafe {
            let unknown = ManuallyDrop::new(std::mem::transmute::<*mut c_void, windows::core::IUnknown>(device));
            if let Ok(queue) = unknown.cast::<ID3D12CommandQueue>() {
                *QUEUE.lock().unwrap_or_else(|e| e.into_inner()) = Some(queue);
            }
        }
    }
    // SAFETY: as above.
    let hr = unsafe { original(this, device, hwnd, desc, fullscreen, restrict, out) };
    if hr >= 0 && !out.is_null() {
        // SAFETY: a successful call wrote the new swap chain there.
        let swap = unsafe { *out };
        if !swap.is_null() {
            // SAFETY: the new object's vtable is live.
            unsafe { hook_swap_chain(swap) };
        }
    }
    hr
}

/// Replaces the swap chain's present slots.
unsafe fn hook_swap_chain(swap: *mut c_void) {
    // SAFETY: the caller passes a live COM object.
    unsafe {
        let vtable = *(swap as *const *const usize);
        let (hook, hook1) = (present as *const () as usize, present1 as *const () as usize);
        let old = patch_slot(vtable, SWAP_PRESENT, hook);
        if old != hook {
            ORIG_PRESENT.store(old, Ordering::Release);
        }
        let old1 = patch_slot(vtable, SWAP_PRESENT1, hook1);
        if old1 != hook1 {
            ORIG_PRESENT1.store(old1, Ordering::Release);
        }
        crate::say!("overlay: swap chain's Present hooked (was {old:#x})");
    }
}

unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> i32 {
    // A panic here would cross the layer's own present call: keep it out of the way of the frame.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        #[cfg(feature = "debug")]
        probe();
        #[cfg(feature = "debug")]
        let at = Instant::now();
        crate::input::pump();
        #[cfg(feature = "debug")]
        note_pump(at.elapsed().as_micros() as u64);
        draw(this);
    }));
    // SAFETY: the swap chain's own method, with its own arguments.
    let original: unsafe extern "system" fn(*mut c_void, u32, u32) -> i32 =
        unsafe { std::mem::transmute(ORIG_PRESENT.load(Ordering::Acquire)) };
    // SAFETY: as above.
    unsafe { original(this, sync, flags) }
}

unsafe extern "system" fn present1(this: *mut c_void, sync: u32, params: *const c_void, dirty: *const c_void) -> i32 {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        #[cfg(feature = "debug")]
        probe();
        #[cfg(feature = "debug")]
        let at = Instant::now();
        crate::input::pump();
        #[cfg(feature = "debug")]
        note_pump(at.elapsed().as_micros() as u64);
        draw(this);
    }));
    // SAFETY: the swap chain's own method, with its own arguments.
    let original: unsafe extern "system" fn(*mut c_void, u32, *const c_void, *const c_void) -> i32 =
        unsafe { std::mem::transmute(ORIG_PRESENT1.load(Ordering::Acquire)) };
    // SAFETY: as above.
    unsafe { original(this, sync, params, dirty) }
}

fn complain(why: String) {
    if !COMPLAINED.swap(true, Ordering::Relaxed) {
        crate::say!("overlay: not drawn: {why}");
    }
}

/// Draws the interface over the frame `swap` is about to present.
fn draw(swap: *mut c_void) {
    if drawing_off() {
        return;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.as_ref().is_none_or(|o| o.swap != swap as usize) {
        match Overlay::new(swap) {
            Ok(overlay) => *state = Some(overlay),
            Err(why) => {
                complain(why);
                return;
            }
        }
    }
    let Some(overlay) = state.as_mut() else { return };
    if !crate::fui::shown() {
        // Nothing to draw yet: make the pass and its atlas/pipeline now, on the loading screen rather
        // than on the first frame that shows a layer (entering a car would hitch there).
        overlay.warm();
        return;
    }
    if let Err(why) = overlay.frame() {
        complain(why);
    }
}

/// One (allocator, list) pair and the fence value its last frame was signalled with.
struct Pair {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    value: Option<u64>,
}

/// What the beats are made of: presents, our own work, and how much the game stalled between two of
/// them. Kept as plain counters so a beat can read them without touching the overlay.
#[cfg(feature = "debug")]
static PRESENTS: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static WORK_US: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static WORK_COUNT: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static WORK_WORST: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static PUMP_US: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static PUMP_WORST: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static SKIPS: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "debug")]
fn note_pump(us: u64) {
    PUMP_US.fetch_add(us, Ordering::Relaxed);
    PUMP_WORST.fetch_max(us, Ordering::Relaxed);
}

/// Says, every five seconds, how the frames went: how many, what ours cost, where they stalled.
#[cfg(feature = "debug")]
fn beat() {
    let mut seen = 0u64;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let presents = PRESENTS.load(Ordering::Relaxed);
        let work = WORK_US.swap(0, Ordering::Relaxed);
        let count = WORK_COUNT.swap(0, Ordering::Relaxed);
        let work_worst = WORK_WORST.swap(0, Ordering::Relaxed);
        let pump = PUMP_US.swap(0, Ordering::Relaxed);
        let pump_worst = PUMP_WORST.swap(0, Ordering::Relaxed);
        let skips = SKIPS.swap(0, Ordering::Relaxed);
        let gap = WORST_GAP.swap(0, Ordering::Relaxed);
        let (looks, look_us, look_worst) = crate::vehmenu::take_look_cost();
        let (tune_us, tune_worst) = crate::input::take_tune_cost();
        crate::say!(
            "beat: {} presents, worst gap {gap} ms | drawn {count}, our work {:.2} ms mean / {:.2} ms worst, input {:.3} ms mean / {:.2} ms worst, {skips} skipped | menu {looks} looks {:.2} ms mean / {:.2} ms worst, tunes {:.2} ms mean / {:.2} ms worst",
            presents - seen,
            work as f64 / count.max(1) as f64 / 1000.0,
            work_worst as f64 / 1000.0,
            pump as f64 / (presents - seen).max(1) as f64 / 1000.0,
            pump_worst as f64 / 1000.0,
            look_us as f64 / looks.max(1) as f64 / 1000.0,
            look_worst as f64 / 1000.0,
            tune_us as f64 / (presents - seen).max(1) as f64 / 1000.0,
            tune_worst as f64 / 1000.0
        );
        seen = presents;
    }
}

struct Overlay {
    swap: usize,
    /// The swap chain's own queue: the draw rides on it, so it is ordered after the frame and before
    /// the present with no wait of any other kind.
    queue: ID3D12CommandQueue,
    device: ID3D12Device,
    pairs: Vec<Pair>,
    heap: ID3D12DescriptorHeap,
    rtv_size: u32,
    /// The back buffer each view was made for (a buffer's pointer stays until the swap chain is resized).
    views: [usize; BUFFERS],
    fence: ID3D12Fence,
    value: u64,
    warmed: bool,
}

/// A swap chain that was presented through and is now gone (or replaced) may still have our lists in
/// flight: a pair may not be freed under the GPU. This waits once, at that moment, and never in a frame.
impl Drop for Overlay {
    fn drop(&mut self) {
        let value = self.value;
        if value == 0 || unsafe { self.fence.GetCompletedValue() } >= value {
            return;
        }
        // SAFETY: an event of our own, a bounded wait (two seconds is a stalled GPU, not a frame) and the
        // event's own handle.
        unsafe {
            let Ok(event) = CreateEventW(None, false.into(), false.into(), None) else { return };
            if self.fence.SetEventOnCompletion(value, event).is_ok() {
                let _ = WaitForSingleObject(event, 2000);
            }
            let _ = CloseHandle(event);
        }
    }
}

impl Overlay {
    fn new(swap: *mut c_void) -> Result<Overlay, String> {
        // SAFETY: a live swap chain; `ManuallyDrop` leaves its count alone.
        let swap = ManuallyDrop::new(unsafe { std::mem::transmute::<*mut c_void, IDXGISwapChain3>(swap) });
        // The queue the swap chain was made with, else the one it names itself.
        let queue: ID3D12CommandQueue = match QUEUE.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            Some(queue) => queue,
            // SAFETY: live swap chain.
            None => unsafe { swap.GetDevice() }.map_err(|e| format!("swap chain has no queue: {e}"))?,
        };
        // SAFETY: the queue's device, handed over in a slot of ours.
        let mut made: Option<ID3D12Device> = None;
        unsafe { queue.GetDevice(&mut made) }.map_err(|e| format!("queue has no device: {e}"))?;
        let device: ID3D12Device = made.ok_or_else(|| "queue has no device".to_owned())?;
        // SAFETY: object creation on a live device.
        unsafe {
            let mut pairs = Vec::with_capacity(SLOTS);
            for _ in 0..SLOTS {
                pairs.push(pair(&device)?);
            }
            let heap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: BUFFERS as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("no descriptor heap: {e}"))?;
            let rtv_size = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(|e| format!("no fence: {e}"))?;
            Ok(Overlay {
                swap: swap.as_raw() as usize,
                queue,
                device,
                pairs,
                heap,
                rtv_size,
                views: [0; BUFFERS],
                fence,
                value: 0,
                warmed: false,
            })
        }
    }

    fn warm(&mut self) {
        if self.warmed {
            return;
        }
        self.warmed = true;
        // SAFETY: a live swap chain; `ManuallyDrop` leaves its count alone.
        let swap = ManuallyDrop::new(unsafe { std::mem::transmute::<*mut c_void, IDXGISwapChain3>(self.swap as *mut c_void) });
        let Ok(desc) = (unsafe { swap.GetDesc1() }) else { return };
        let device = self.device.clone();
        let format = desc.Format;
        // The atlas upload and the first pipeline compile take a couple of seconds; compiling on this
        // thread would freeze the frame it is first presented on, so it runs on its own thread. A frame
        // that needs the pass before it finishes waits for it there (never during a loading screen).
        let spawned = std::thread::Builder::new()
            .name("horizon-fui-warm".to_owned())
            .spawn(move || crate::fui::warm(&device, format));
        if spawned.is_err() {
            crate::fui::warm(&self.device, format);
        }
    }

    fn view(&self, index: usize) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        // SAFETY: the heap holds `BUFFERS` descriptors and `index` is a back buffer's.
        unsafe {
            let mut handle = self.heap.GetCPUDescriptorHandleForHeapStart();
            handle.ptr += index.min(BUFFERS - 1) as usize * self.rtv_size as usize;
            handle
        }
    }

    /// The first pair whose frame's fence has completed (with its index, its ring turn), else a new one (the
    /// GPU is behind). When even the grown pool is busy, this present goes without a draw: nothing here ever
    /// waits for the GPU, since a wait on this thread stalls the game's own frame.
    fn pair(&mut self) -> Option<(usize, &mut Pair)> {
        let done = unsafe { self.fence.GetCompletedValue() };
        if let Some(at) = self.pairs.iter().position(|p| p.value.is_none_or(|v| done >= v)) {
            return Some((at, self.pairs.get_mut(at)?));
        }
        if self.pairs.len() < SLOTS_MOST {
            let mut made = pair(&self.device).ok()?;
            made.value = None;
            self.pairs.push(made);
            let at = self.pairs.len() - 1;
            return Some((at, self.pairs.last_mut()?));
        }
        None
    }

    fn frame(&mut self) -> Result<(), String> {
        #[cfg(feature = "debug")]
        let started = Instant::now();
        // SAFETY: a live swap chain; `ManuallyDrop` leaves its count alone.
        let swap =
            ManuallyDrop::new(unsafe { std::mem::transmute::<*mut c_void, IDXGISwapChain3>(self.swap as *mut c_void) });
        let index = unsafe { swap.GetCurrentBackBufferIndex() } as usize;
        let view = index.min(BUFFERS - 1);
        // SAFETY: the current buffer exists.
        let back: ID3D12Resource = unsafe { swap.GetBuffer(index as u32) }.map_err(|e| format!("no back buffer: {e}"))?;
        // SAFETY: live swap chain.
        let desc = unsafe { swap.GetDesc1() }.map_err(|e| format!("no swap chain description: {e}"))?;
        // A new buffer (a resize) gets its view made once.
        if self.views[view] != back.as_raw() as usize {
            // SAFETY: the back buffer is a render target resource; a view into its own heap slot.
            unsafe { self.device.CreateRenderTargetView(&back, None, self.view(view)) };
            self.views[view] = back.as_raw() as usize;
        }
        let rtv = self.view(view);
        let size = [desc.Width, desc.Height];
        let queue = self.queue.clone();
        let fence = self.fence.clone();
        let device = self.device.clone();
        let next = self.value + 1;
        let Some((turn, pair)) = self.pair() else {
            #[cfg(feature = "debug")]
            SKIPS.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        };
        // SAFETY: the pair is done with its last frame (checked above); the list is closed.
        unsafe {
            pair.allocator
                .Reset()
                .map_err(|e| format!("allocator reset: {e}"))?;
            pair.list.Reset(&pair.allocator, None).map_err(|e| format!("list reset: {e}"))?;
            pair.list.ResourceBarrier(&[transition(
                &back,
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
        }
        crate::fui::record(&device, &pair.list, rtv, size, desc.Format, turn);
        // SAFETY: as the first barrier: back to what the present expects.
        unsafe {
            pair.list.ResourceBarrier(&[transition(
                &back,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            )]);
            pair.list.Close().map_err(|e| format!("list close: {e}"))?;
        }
        let list: ID3D12CommandList = pair.list.cast().map_err(|e| format!("list cast: {e}"))?;
        // SAFETY: a closed list on the layer's presenting queue: it runs after the frame's own work
        // and before the present this hook passes on to.
        unsafe {
            queue.ExecuteCommandLists(&[Some(list)]);
            queue.Signal(&fence, next).map_err(|e| format!("queue signal: {e}"))?;
        }
        pair.value = Some(next);
        self.value = next;
        #[cfg(feature = "debug")]
        {
            let took = started.elapsed().as_micros() as u64;
            WORK_US.fetch_add(took, Ordering::Relaxed);
            WORK_COUNT.fetch_add(1, Ordering::Relaxed);
            WORK_WORST.fetch_max(took, Ordering::Relaxed);
        }
        Ok(())
    }
}

/// A new (allocator, list) pair, its list closed.
fn pair(device: &ID3D12Device) -> Result<Pair, String> {
    // SAFETY: object creation on a live device.
    unsafe {
        let allocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .map_err(|e| format!("no command allocator: {e}"))?;
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
            .map_err(|e| format!("no command list: {e}"))?;
        // Closed until a frame records into it (an allocator cannot be reset under an open list).
        list.Close().map_err(|e| format!("list close: {e}"))?;
        Ok(Pair { allocator, list, value: None })
    }
}

/// A transition of one whole resource.
fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateAfter: after,
                StateBefore: before,
            }),
        },
    }
}
