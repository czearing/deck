//! Lets a libretro core draw with the graphics chip. It draws out of sight in the window's own OpenGL, and the picture is
//! read back, so everything else treats it like one drawn in memory. One that needs the old OpenGL gets its own.
use eframe::glow::{self, HasContext as _, PixelPackData};
use libloading::Library;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::sync::{Arc, OnceLock};

/// What a core asks for, as libretro lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ask {
    kind: c_uint,
    reset: Option<unsafe extern "C" fn()>,
    target: Option<unsafe extern "C" fn() -> usize>,
    find: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
    depth: bool,
    stencil: bool,
    /// Its first row is the bottom one.
    upward: bool,
    version: [c_uint; 2],
    keep: bool,
    end: Option<unsafe extern "C" fn()>,
    debug: bool,
}

pub struct Gpu {
    gl: Arc<glow::Context>,
    ask: Option<Ask>,
    target: Option<glow::Framebuffer>,
    most: [usize; 2],
    read: Vec<u8>,
    /// How the core left things.
    left: Option<Left>,
    old: Option<Old>,
}

/// The old OpenGL, which the window doesn't have.
struct Old {
    own: *mut c_void,
    window: *mut c_void,
}

// SAFETY: only used by the thread that draws.
unsafe impl Send for Old {}

impl Old {
    /// Made with the window's still the one in use.
    fn new() -> Option<(Self, glow::Context)> {
        // SAFETY: plain calls, each checked.
        unsafe {
            let old = Old { own: sys::make()?, window: sys::current() };
            old.on();
            let gl = glow::Context::from_loader_function_cstr(|n| real(n.as_ptr()));
            old.off();
            Some((old, gl))
        }
    }

    fn on(&self) {
        // SAFETY: neither is ever let go of.
        unsafe { sys::using(self.own) };
    }

    fn off(&self) {
        // SAFETY: as above.
        unsafe { sys::using(self.window) };
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use super::{c_int, c_void};
    use std::ptr::null_mut;

    #[link(name = "OpenGL", kind = "framework")]
    extern "C" {
        fn CGLChoosePixelFormat(wants: *const c_int, format: *mut *mut c_void, found: *mut c_int) -> c_int;
        fn CGLDestroyPixelFormat(format: *mut c_void) -> c_int;
        fn CGLCreateContext(format: *mut c_void, share: *mut c_void, made: *mut *mut c_void) -> c_int;
        #[link_name = "CGLGetCurrentContext"]
        pub fn current() -> *mut c_void;
        #[link_name = "CGLSetCurrentContext"]
        pub fn using(context: *mut c_void) -> c_int;
    }

    pub unsafe fn make() -> Option<*mut c_void> {
        // Drawn by the graphics chip, by the one that saves power if there are two.
        let wants = [73, 96, 0];
        let (mut format, mut found, mut own) = (null_mut(), 0, null_mut());
        if CGLChoosePixelFormat(wants.as_ptr(), &mut format, &mut found) != 0 || format.is_null() {
            return None;
        }
        let made = CGLCreateContext(format, null_mut(), &mut own);
        CGLDestroyPixelFormat(format);
        (made == 0).then_some(own)
    }
}

#[cfg(windows)]
mod sys {
    use super::{c_int, c_void};

    #[link(name = "opengl32")]
    extern "system" {
        fn wglCreateContext(on: *mut c_void) -> *mut c_void;
        fn wglGetCurrentDC() -> *mut c_void;
        fn wglMakeCurrent(on: *mut c_void, context: *mut c_void) -> c_int;
        #[link_name = "wglGetCurrentContext"]
        pub fn current() -> *mut c_void;
    }

    pub unsafe fn make() -> Option<*mut c_void> {
        Some(wglCreateContext(wglGetCurrentDC())).filter(|c| !c.is_null())
    }

    pub unsafe fn using(context: *mut c_void) -> c_int {
        wglMakeCurrent(wglGetCurrentDC(), context)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod sys {
    use super::c_void;

    pub unsafe fn make() -> Option<*mut c_void> {
        None
    }

    pub unsafe fn current() -> *mut c_void {
        std::ptr::null_mut()
    }

    pub unsafe fn using(_: *mut c_void) {}
}

/// What the window's own drawing changes, which a core takes to be as it left it.
struct Left {
    places: [Option<glow::Framebuffer>; 2],
    program: Option<glow::Program>,
    corners: Option<glow::VertexArray>,
    buffer: Option<glow::Buffer>,
    unit: u32,
    /// The picture bound to the first unit, and what reads it.
    texture: (Option<glow::Texture>, Option<glow::Sampler>),
    on: [bool; SWITCHES.len()],
    blend: [u32; 6],
    mask: [bool; 4],
    boxes: [[i32; 4]; 2],
    unpack: [i32; 2],
}

const SWITCHES: [u32; 7] =
    [glow::BLEND, glow::CULL_FACE, glow::DEPTH_TEST, glow::SCISSOR_TEST, glow::STENCIL_TEST, glow::POLYGON_OFFSET_FILL, glow::FRAMEBUFFER_SRGB];
const BLEND: [u32; 6] =
    [glow::BLEND_SRC_RGB, glow::BLEND_DST_RGB, glow::BLEND_SRC_ALPHA, glow::BLEND_DST_ALPHA, glow::BLEND_EQUATION_RGB, glow::BLEND_EQUATION_ALPHA];
const UNPACK: [u32; 2] = [glow::UNPACK_ALIGNMENT, glow::UNPACK_ROW_LENGTH];

static TARGET: OnceLock<usize> = OnceLock::new();

unsafe extern "C" fn target() -> usize {
    TARGET.get().copied().unwrap_or(0)
}

/// Finds one of OpenGL's functions for a core.
unsafe extern "C" fn find(name: *const c_char) -> *const c_void {
    if std::ffi::CStr::from_ptr(name) == c"glEnableVertexAttribArray" { enable as *const c_void } else { real(name) }
}

/// Turns on a list of values for drawing. The N64 core turns on one it never fills, and a Mac then draws nothing at all, so
/// one without values gets those at hand.
unsafe extern "system" fn enable(list: c_uint) {
    type On = unsafe extern "system" fn(c_uint);
    type Get = unsafe extern "system" fn(c_uint, c_uint, *mut c_int);
    type Fill = unsafe extern "system" fn(c_uint, c_int, c_uint, u8, c_int, *const c_void);
    static ALL: OnceLock<Option<(On, Get, Fill)>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let [on, get, fill] = [c"glEnableVertexAttribArray", c"glGetVertexAttribiv", c"glVertexAttribPointer"].map(|n| real(n.as_ptr()));
        if on.is_null() || get.is_null() || fill.is_null() {
            return None;
        }
        Some((std::mem::transmute::<*const c_void, On>(on), std::mem::transmute::<*const c_void, Get>(get), std::mem::transmute::<*const c_void, Fill>(fill)))
    });
    let Some((on, get, fill)) = all else { return };
    let mut from = 0;
    get(list, glow::VERTEX_ATTRIB_ARRAY_BUFFER_BINDING, &mut from);
    if from == 0 {
        fill(list, 4, glow::FLOAT, 0, 0, std::ptr::null());
    }
    on(list);
}

unsafe extern "C" fn real(name: *const c_char) -> *const c_void {
    type Find = unsafe extern "system" fn(*const c_char) -> *const c_void;
    static LIB: OnceLock<Option<Library>> = OnceLock::new();
    let (lib, ask) = match std::env::consts::OS {
        "windows" => ("opengl32.dll", "wglGetProcAddress"),
        "macos" => ("/System/Library/Frameworks/OpenGL.framework/OpenGL", ""),
        _ => ("libEGL.so.1", "eglGetProcAddress"),
    };
    let Some(lib) = LIB.get_or_init(|| Library::new(lib).ok()) else { return std::ptr::null() };
    if !ask.is_empty() {
        let at = lib.get::<Find>(ask.as_bytes()).map_or(std::ptr::null(), |f| f(name));
        // Windows has a few ways to say there's none, and gives its oldest functions only by name.
        if !matches!(at as isize, -1..=3) {
            return at;
        }
    }
    let name = std::ffi::CStr::from_ptr(name).to_bytes_with_nul();
    lib.get::<unsafe extern "C" fn()>(name).map_or(std::ptr::null(), |f| *f as *const c_void)
}

impl Gpu {
    pub fn new(gl: Arc<glow::Context>) -> Self {
        Gpu { gl, ask: None, target: None, most: [0; 2], read: Vec::new(), left: None, old: None }
    }

    /// Whether the core can have what it asks for. Any OpenGL will do, but not Vulkan or Direct3D.
    pub fn take(&mut self, ask: &mut Ask) -> bool {
        let v = self.gl.version();
        let fits = match ask.kind {
            1 => self.older(),
            3 => [v.major, v.minor] >= ask.version,
            _ => false,
        };
        if fits {
            ask.target = Some(target);
            // What the newer kind needs would undo how the older one's cores draw.
            ask.find = Some(if ask.kind == 1 { real } else { find });
            self.ask = Some(*ask);
        }
        fits
    }

    fn older(&mut self) -> bool {
        if self.old.is_none() {
            let Some((old, gl)) = Old::new() else { return false };
            (self.old, self.gl) = (Some(old), Arc::new(gl));
        }
        true
    }

    /// Makes the place to draw. The core is then to be told with what this gives back.
    pub fn make(&mut self, most: [usize; 2]) -> Option<unsafe extern "C" fn()> {
        let (gl, ask) = (&self.gl, self.ask?);
        self.old.iter().for_each(|o| o.on());
        let [w, h] = most.map(|v| v.clamp(1, 4096) as i32);
        // SAFETY: the window's context is current on this thread.
        unsafe {
            let fb = gl.create_framebuffer().ok()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
            let parts = [(glow::RGBA8, glow::COLOR_ATTACHMENT0), (glow::DEPTH24_STENCIL8, glow::DEPTH_STENCIL_ATTACHMENT)];
            for (kind, part) in parts.into_iter().take(1 + (ask.depth || ask.stencil) as usize) {
                let b = gl.create_renderbuffer().ok()?;
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(b));
                gl.renderbuffer_storage(glow::RENDERBUFFER, kind, w, h);
                gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, part, glow::RENDERBUFFER, Some(b));
            }
            gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            let _ = TARGET.set(fb.0.get() as usize);
            (self.target, self.most) = (Some(fb), [w as usize, h as usize]);
        }
        self.old.iter().for_each(|o| o.off());
        ask.reset
    }

    /// What was drawn, as rows of blue, green, red and an unused byte, and whether the bottom one is first.
    pub fn picture(&mut self, size: [usize; 2]) -> Option<(&[u8], bool)> {
        let (gl, ask) = (&self.gl, self.ask?);
        if size[0] > self.most[0] || size[1] > self.most[1] {
            return None;
        }
        self.read.resize(size[0] * size[1] * 4, 0);
        // SAFETY: as above, with room for the whole picture. The core finds everything as it left it.
        unsafe {
            let was = gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING);
            let packed = gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.target);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            let to = PixelPackData::Slice(Some(&mut self.read));
            gl.read_pixels(0, 0, size[0] as i32, size[1] as i32, glow::BGRA, glow::UNSIGNED_BYTE, to);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, packed);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, was);
        }
        Some((&self.read, ask.upward))
    }

    /// Puts things as the core left them, before it runs.
    pub fn begin(&mut self) {
        if self.target.is_none() {
            return;
        }
        let gl = &self.gl;
        if let Some(o) = &self.old {
            o.on();
            // SAFETY: as above.
            return unsafe { gl.bind_framebuffer(glow::FRAMEBUFFER, self.target) };
        }
        // SAFETY: as above.
        unsafe {
            let Some(l) = self.left.take() else { return gl.bind_framebuffer(glow::FRAMEBUFFER, self.target) };
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, l.places[0]);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, l.places[1]);
            gl.use_program(l.program);
            gl.bind_vertex_array(l.corners);
            gl.bind_buffer(glow::ARRAY_BUFFER, l.buffer);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, l.texture.0);
            gl.bind_sampler(0, l.texture.1);
            gl.active_texture(l.unit);
            for (what, on) in SWITCHES.into_iter().zip(l.on) {
                if on { gl.enable(what) } else { gl.disable(what) }
            }
            let [a, b, c, d, rgb, alpha] = l.blend;
            gl.blend_func_separate(a, b, c, d);
            gl.blend_equation_separate(rgb, alpha);
            let [r, g, b, a] = l.mask;
            gl.color_mask(r, g, b, a);
            let [[x, y, w, h], [sx, sy, sw, sh]] = l.boxes;
            gl.viewport(x, y, w, h);
            gl.scissor(sx, sy, sw, sh);
            UNPACK.into_iter().zip(l.unpack).for_each(|(k, v)| gl.pixel_store_i32(k, v));
        }
    }

    /// Notes how the core leaves things, and puts back what the window's own drawing doesn't set by itself.
    pub fn end(&mut self) {
        if self.target.is_none() {
            return;
        }
        if let Some(o) = &self.old {
            return o.off();
        }
        let gl = &self.gl;
        // SAFETY: as above.
        unsafe {
            let unit = gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32;
            gl.active_texture(glow::TEXTURE0);
            let four = |what| {
                let mut v = [0; 4];
                gl.get_parameter_i32_slice(what, &mut v);
                v
            };
            self.left = Some(Left {
                places: [glow::DRAW_FRAMEBUFFER_BINDING, glow::READ_FRAMEBUFFER_BINDING].map(|p| gl.get_parameter_framebuffer(p)),
                program: gl.get_parameter_program(glow::CURRENT_PROGRAM),
                corners: gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING),
                buffer: gl.get_parameter_buffer(glow::ARRAY_BUFFER_BINDING),
                unit,
                texture: (gl.get_parameter_texture(glow::TEXTURE_BINDING_2D), gl.get_parameter_sampler(glow::SAMPLER_BINDING)),
                on: SWITCHES.map(|s| gl.is_enabled(s)),
                blend: BLEND.map(|b| gl.get_parameter_i32(b) as u32),
                mask: gl.get_parameter_bool_array::<4>(glow::COLOR_WRITEMASK),
                boxes: [glow::VIEWPORT, glow::SCISSOR_BOX].map(four),
                unpack: UNPACK.map(|k| gl.get_parameter_i32(k)),
            });
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.bind_sampler(0, None);
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::POLYGON_OFFSET_FILL);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
        }
    }
}
