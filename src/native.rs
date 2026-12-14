use std::sync::Arc;

use alacritty::{
    config::font::Font,
    display::{
        SizeInfo,
        color::Rgb,
        content::{RenderableCell, RenderableCursor},
        cursor::IntoRects,
    },
    gl,
    renderer::{GlyphCache, Renderer, platform, rects::RenderLines},
};
#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::{Result, ensure};
use crossfont::{Rasterize, Rasterizer, Size};
use glutin::{
    context::{NotCurrentContext, PossiblyCurrentContext, PossiblyCurrentGlContext},
    display::Display,
};
#[cfg(target_os = "macos")]
use raw_window_handle::AppKitDisplayHandle;
use raw_window_handle::RawDisplayHandle;
#[cfg(target_os = "linux")]
use raw_window_handle::WaylandDisplayHandle;
use warpui::image_cache::StaticImage;

use crate::Preferences;

pub struct TerminalRenderer {
    surface: Option<Surface>,
    errors: Option<async_channel::Sender<String>>,
}

#[cfg(target_os = "macos")]
fn terminal_display() -> Result<Display> {
    let handle = RawDisplayHandle::AppKit(AppKitDisplayHandle::new());
    Ok(platform::create_gl_display(handle, None, false)?)
}

#[cfg(target_os = "linux")]
fn terminal_display() -> Result<Display> {
    use std::{cell::RefCell, ptr::NonNull};
    use wayland_client::Connection;

    // WarpUI can terminate its EGL display when closing a window. Keep a separate
    // Wayland connection for all of the main thread's terminal contexts.
    thread_local! {
        static EGL: RefCell<Option<(Display, Connection)>> = const { RefCell::new(None) };
    }
    EGL.with(|egl| {
        let mut egl = egl.borrow_mut();
        if let Some((display, _)) = egl.as_ref() {
            return Ok(display.clone());
        }
        let connection = Connection::connect_to_env()
            .context("Cannot open a Wayland connection for terminal rendering")?;
        let display = NonNull::new(connection.backend().display_ptr().cast())
            .context("Missing native Wayland display")?;
        let handle = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display));
        let display = platform::create_gl_display(handle, None, true)?;
        *egl = Some((display.clone(), connection));
        Ok(display)
    })
}

// A window shares one context and glyph atlas. Each pane owns its resulting scene image.
struct Surface {
    renderer: Renderer,
    glyphs: GlyphCache,
    family: String,
    line_spacing_px: i8,
    framebuffer: u32,
    buffer: u32,
    capacity: [i32; 2],
    context: PossiblyCurrentContext,
}

fn line_spacing_px(prefs: &Preferences, scale: f32) -> i8 {
    (f32::from(prefs.line_spacing) * scale).round() as i8
}

fn font(prefs: &Preferences, scale: f32) -> Font {
    let mut font = Font::default()
        .with_family(prefs.font_family.clone())
        .with_size(Size::new(prefs.font_size.into()).scale(scale));
    // Alacritty uses the cell offset to extend its built-in box drawing glyphs.
    font.offset.y = line_spacing_px(prefs, scale);
    font
}

impl Surface {
    fn new(scale: f32, prefs: &Preferences) -> Result<Self> {
        let display = terminal_display()?;
        let config = platform::pick_gl_config(&display, None).map_err(anyhow::Error::msg)?;
        let context = platform::create_gl_context(&display, &config, None)?;
        #[cfg(target_os = "macos")]
        let NotCurrentContext::Cgl(context) = context;
        #[cfg(target_os = "macos")]
        let context = PossiblyCurrentContext::Cgl(context.make_current_surfaceless()?);
        #[cfg(target_os = "linux")]
        let NotCurrentContext::Egl(context) = context;
        #[cfg(target_os = "linux")]
        let context = PossiblyCurrentContext::Egl(context.make_current_surfaceless()?);
        let mut renderer = Renderer::new(&context, None)?;
        let font = font(prefs, scale);
        let mut glyphs = GlyphCache::new(Rasterizer::new()?, &font)?;
        renderer.with_loader(|mut loader| glyphs.load_common_glyphs(&mut loader));
        let (mut framebuffer, mut buffer) = (0, 0);
        // SAFETY: Alacritty loaded GL for the current main-thread context.
        unsafe {
            gl::GenFramebuffers(1, &mut framebuffer);
            gl::GenRenderbuffers(1, &mut buffer);
        }
        Ok(Self {
            renderer,
            glyphs,
            family: prefs.font_family.clone(),
            line_spacing_px: font.offset.y,
            framebuffer,
            buffer,
            capacity: [0; 2],
            context,
        })
    }

    fn activate(&self) -> Result<()> {
        if !self.context.is_current() {
            #[cfg(target_os = "macos")]
            let PossiblyCurrentContext::Cgl(context) = &self.context;
            #[cfg(target_os = "linux")]
            let PossiblyCurrentContext::Egl(context) = &self.context;
            context.make_current_surfaceless()?;
        }
        Ok(())
    }

    fn prepare(&mut self, width: i32, height: i32, scale: f32, prefs: &Preferences) -> Result<()> {
        self.activate()?;
        let line_spacing_px = line_spacing_px(prefs, scale);
        if self.family != prefs.font_family
            || self.glyphs.font_size != Size::new(prefs.font_size.into()).scale(scale)
            || self.line_spacing_px != line_spacing_px
        {
            self.glyphs.update_font_size(&font(prefs, scale))?;
            self.family.clone_from(&prefs.font_family);
            self.line_spacing_px = line_spacing_px;
            self.renderer
                .with_loader(|mut loader| self.glyphs.reset_glyph_cache(&mut loader));
        }
        // SAFETY: these names belong to this context, and the viewport fits the backing store.
        unsafe {
            gl::BindFramebuffer(gl::FRAMEBUFFER, self.framebuffer);
            if width > self.capacity[0] || height > self.capacity[1] {
                let w = width.max(self.capacity[0]);
                let h = height.max(self.capacity[1]);
                gl::BindRenderbuffer(gl::RENDERBUFFER, self.buffer);
                gl::RenderbufferStorage(gl::RENDERBUFFER, gl::RGBA8, w, h);
                gl::FramebufferRenderbuffer(
                    gl::FRAMEBUFFER,
                    gl::COLOR_ATTACHMENT0,
                    gl::RENDERBUFFER,
                    self.buffer,
                );
                ensure!(
                    gl::CheckFramebufferStatus(gl::FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE,
                    "incomplete Alacritty framebuffer ({w}x{h})"
                );
                self.capacity = [w, h];
            }
            gl::Enable(gl::SCISSOR_TEST);
            gl::Scissor(0, 0, width, height);
        }
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.activate()
            .expect("cannot activate Alacritty context for cleanup");
        // SAFETY: renderer and atlas drop next, before their owning context.
        unsafe {
            gl::DeleteFramebuffers(1, &self.framebuffer);
            gl::DeleteRenderbuffers(1, &self.buffer);
        }
    }
}

impl TerminalRenderer {
    pub fn new(errors: async_channel::Sender<String>) -> Self {
        Self {
            surface: None,
            errors: Some(errors),
        }
    }

    pub fn report_failure(&mut self, error: anyhow::Error) {
        if let Some(errors) = self.errors.take() {
            let message = format!("Alacritty OpenGL: {error:#}");
            eprintln!("{message}");
            if let Err(err) = errors.try_send(message) {
                eprintln!("Cannot notify window: {err}");
            }
        }
    }

    pub fn draw(
        &mut self,
        dimensions: [i32; 2],
        scale: f32,
        prefs: &Preferences,
        background: Rgb,
        cells: impl Iterator<Item = RenderableCell>,
        cursor: Option<RenderableCursor>,
    ) -> Result<Arc<StaticImage>> {
        let [width, height] = dimensions;
        ensure!(
            width > 0 && height > 0 && scale > 0.,
            "invalid pane dimensions"
        );
        if self.surface.is_none() {
            self.surface = Some(Surface::new(scale, prefs)?);
        }
        let surface = self.surface.as_mut().unwrap();
        surface.prepare(width, height, scale, prefs)?;
        let size = SizeInfo::new(
            width as f32,
            height as f32,
            f32::from(prefs.cell[0]) * scale,
            f32::from(prefs.cell[1]) * scale,
            0.,
            0.,
            false,
        );
        let renderer = &mut surface.renderer;
        renderer.resize(&size);
        renderer.clear(background, 1.);
        let mut lines = RenderLines::new();
        renderer.draw_cells(
            &size,
            &mut surface.glyphs,
            cells.inspect(|cell| lines.update(cell)),
        );
        let metrics = surface.glyphs.font_metrics();
        let mut rects = lines.rects(&metrics, &size);
        if let Some(cursor) = cursor {
            rects.extend(cursor.rects(&size, 0.15));
        }
        renderer.draw_rects(&size, &metrics, rects);
        let stride = width as usize * 4;
        let mut pixels = vec![0u8; stride * height as usize];
        // SAFETY: GL writes exactly four bytes per pixel into the owned, aligned rows.
        unsafe {
            gl::ReadPixels(
                0,
                0,
                width,
                height,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                pixels.as_mut_ptr().cast(),
            );
            let error = gl::GetError();
            ensure!(error == gl::NO_ERROR, "Alacritty OpenGL error: {error:#x}");
        }
        // OpenGL starts at the bottom; WarpUI images start at the top.
        let (top, bottom) = pixels.split_at_mut(stride * (height as usize / 2));
        for (a, b) in top
            .chunks_exact_mut(stride)
            .zip(bottom.rchunks_exact_mut(stride))
        {
            a.swap_with_slice(b);
        }
        Ok(Arc::new(StaticImage::from_rgba(
            width as u32,
            height as u32,
            pixels,
        )))
    }
}
