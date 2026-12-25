//! Entry point + winit/glutin/egui integration (thin platform layer).
//!
//! We do not use eframe because its input pipeline (egui-winit) drops physical
//! keys without an egui representation — IntlYen / IntlRo / Convert /
//! NonConvert / KanaMode / Lang1-5 / distinct numpad keys — which the PLAN's
//! keymap contract requires. Here every `WindowEvent::KeyboardInput` is seen at
//! the winit level, with full `PhysicalKey::Code` coverage.

#![forbid(unsafe_op_in_unsafe_fn)]
// rfb_link is re-exported through net; keep it public so rfb-protocol usage
// stays isolated and greppable.
pub mod rfb_link;

mod app;
mod keymap;
mod net;
mod profile;
mod secrets;
mod ui_theme;
mod view;

use std::num::NonZeroU32;
use std::sync::Arc;

use glutin::context::ContextAttributesBuilder;
use glutin::display::GetGlDisplay;
use glutin::prelude::*;
use glutin::surface::{SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::DisplayBuilder;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey, PhysicalKey};
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{Window, WindowAttributes};

use app::App;
use net::NetHandle;

/// Command-line options (also used internally to spawn extra windows).
#[derive(Debug, Default, PartialEq)]
struct CliOptions {
    /// Preselect this profile on startup (`--profile <name>`).
    profile: Option<String>,
    /// Connect immediately on startup (`--connect`).
    connect: bool,
    /// Child window spawned by 「＋新規ウィンドウ」: never writes the
    /// shared config file (`--child-window`, internal).
    child_window: bool,
    /// `--help` / `-h`: print usage and exit.
    help: bool,
    /// `--version` / `-V`: print version and exit.
    version: bool,
}

const USAGE: &str = "\
GlintVNC for Linux — RFB 3.3/3.7/3.8 VNC viewer

USAGE:
    glintvnc-app [OPTIONS]

OPTIONS:
    --profile <名前>   起動時にそのプロファイルを選択する (--profile=<名前> も可)
    --connect          起動直後に接続する
    -h, --help         このヘルプを表示して終了
    -V, --version      バージョンを表示して終了

    --child-window     内部用 (「＋新規ウィンドウ」から自動で渡されます)

設定ファイル: ~/.config/glintvnc-linux/config.toml
パスワードは OS の秘密情報ストア (Secret Service) にのみ保存されます。";

/// Parse `std::env::args` (without argv[0]). Unknown arguments are ignored
/// so desktop-file / AppImage wrappers passing their own flags cannot break
/// startup. A trailing `--profile` without a value is ignored.
fn parse_cli_args<I: IntoIterator<Item = String>>(args: I) -> CliOptions {
    let mut opts = CliOptions::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--profile" => {
                if let Some(name) = it.next() {
                    opts.profile = Some(name);
                }
            }
            "--connect" => opts.connect = true,
            "--child-window" => opts.child_window = true,
            "-h" | "--help" => opts.help = true,
            "-V" | "--version" => opts.version = true,
            _ => {
                if let Some(name) = arg.strip_prefix("--profile=") {
                    if !name.is_empty() {
                        opts.profile = Some(name.to_string());
                    }
                }
            }
        }
    }
    opts
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    log::info!("glintvnc-app starting (DISPLAY-dependent GUI)");
    let opts = parse_cli_args(std::env::args().skip(1));
    if opts.help {
        println!("{USAGE}");
        return;
    }
    if opts.version {
        println!("glintvnc-app {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Err(e) = run(opts) {
        log::error!("fatal: {e}");
        eprintln!("glintvnc-app: fatal: {e}");
        std::process::exit(1);
    }
}

fn run(opts: CliOptions) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::builder().build()?;
    let mut handler = GuiHandler {
        cli: opts,
        ..Default::default()
    };
    event_loop.run_app(&mut handler)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// GL + window + egui state
// ---------------------------------------------------------------------------

struct GlState {
    gl_display: glutin::display::Display,
    surface: glutin::surface::Surface<WindowSurface>,
    context: glutin::context::PossiblyCurrentContext,
}

impl GlState {
    /// Create window + GL context + surface (first `resumed`).
    fn create(
        event_loop: &ActiveEventLoop,
        attrs: WindowAttributes,
    ) -> Result<(Window, GlState), Box<dyn std::error::Error>> {
        let template_builder = glutin::config::ConfigTemplateBuilder::new().with_alpha_size(8);
        let (window, gl_config) = DisplayBuilder::new()
            .with_window_attributes(Some(attrs))
            .build(event_loop, template_builder, |mut configs| {
                configs.next().expect("no GL configs available")
            })?;
        let window = window.expect("window requested via with_window_attributes");

        let raw_window_handle = window.window_handle()?.as_raw();
        let context_attributes = ContextAttributesBuilder::new().build(Some(raw_window_handle));
        let fallback_attributes = ContextAttributesBuilder::new().build(None);
        let not_current = unsafe {
            gl_config
                .display()
                .create_context(&gl_config, &context_attributes)
                .or_else(|_| {
                    gl_config
                        .display()
                        .create_context(&gl_config, &fallback_attributes)
                })?
        };

        let (w, h): (u32, u32) = window.inner_size().into();
        let surface_attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            raw_window_handle,
            NonZeroU32::new(w.max(1)).unwrap(),
            NonZeroU32::new(h.max(1)).unwrap(),
        );
        let surface = unsafe {
            gl_config
                .display()
                .create_window_surface(&gl_config, &surface_attrs)?
        };
        let context = not_current.make_current(&surface)?;
        let _ =
            surface.set_swap_interval(&context, SwapInterval::Wait(NonZeroU32::new(1).unwrap()));

        Ok((
            window,
            GlState {
                gl_display: gl_config.display(),
                surface,
                context,
            },
        ))
    }
}

// ---------------------------------------------------------------------------
// ApplicationHandler
// ---------------------------------------------------------------------------

#[derive(Default)]
struct GuiHandler {
    cli: CliOptions,
    gl: Option<GlState>,
    window: Option<Window>,
    painter: Option<egui_glow::Painter>,
    app: Option<App>,
    /// winit modifier state between events.
    modifiers: ModifiersState,
    last_cursor_pos: Option<winit::dpi::PhysicalPosition<f64>>,
    /// Mouse buttons winit has reported pressed and not yet released.
    /// Used by the `CursorLeft` stuck-button guard: a release that happens
    /// outside the window is never delivered, so egui's button state would
    /// stay stale and re-press the remote button when the pointer returns.
    held_mouse_buttons: Vec<MouseButton>,
}

/// winit mouse button → egui pointer button.
fn egui_button_from_mouse(button: MouseButton) -> Option<egui::PointerButton> {
    match button {
        MouseButton::Left => Some(egui::PointerButton::Primary),
        MouseButton::Right => Some(egui::PointerButton::Secondary),
        MouseButton::Middle => Some(egui::PointerButton::Middle),
        MouseButton::Back => Some(egui::PointerButton::Extra1),
        MouseButton::Forward => Some(egui::PointerButton::Extra2),
        _ => None,
    }
}

impl GuiHandler {
    fn egui_key_from_winit(key: &WinitKey) -> Option<egui::Key> {
        match key {
            WinitKey::Named(n) => named_to_egui(n),
            WinitKey::Character(s) => egui::Key::from_name(s.as_str()),
            WinitKey::Dead(_) | WinitKey::Unidentified(_) => None,
        }
    }

    fn handle_key_event(&mut self, event: &winit::event::KeyEvent) {
        let pressed = event.state == ElementState::Pressed;
        let egui_key = Self::egui_key_from_winit(&event.logical_key);
        let egui_phys = match &event.physical_key {
            PhysicalKey::Code(code) => egui::Key::from_name(&format!("{code:?}")),
            PhysicalKey::Unidentified(_) => None,
        };

        let Some(app) = self.app.as_mut() else { return };

        // Remap editor key capture: while the profile editor is open and a
        // remap row is armed (「記録」), the next physical key press fills
        // that row's physical key and is consumed here — before egui widget
        // input and before remote keymap handling (the editor is modal).
        // Releases pass through untouched.
        if pressed {
            if let PhysicalKey::Code(code) = event.physical_key {
                if app.capture_key_for_remap(code) {
                    return;
                }
            }
        }

        // Order matters (1文字→2文字 bug): the physical key must be handled
        // BEFORE its text echo. on_key arms the echo guard / registers the
        // held-key suppression; on_text (KeyEvent.text, initial press only)
        // then knows this text belongs to a press already sent as a keysym
        // and drops it instead of sending a second unicode character.
        if let PhysicalKey::Code(code) = event.physical_key {
            // winit KeyEvent carries no modifiers field; use the state from
            // the last ModifiersChanged event (standard winit pattern).
            app.on_key(
                code,
                pressed,
                self.modifiers,
                event.repeat,
                egui_key,
                egui_phys,
            );
        }
        if pressed {
            if let Some(text) = event.text.as_ref() {
                app.on_text(text);
            }
        }
    }

    fn redraw(&mut self) {
        let Some((window, gl)) = self.window.as_ref().zip(self.gl.as_ref()) else {
            return;
        };
        let Some(painter) = self.painter.as_mut() else {
            return;
        };
        let Some(app) = self.app.as_mut() else { return };

        let size = window.inner_size();
        let pixels_per_point = window.scale_factor() as f32;
        let size_points = egui::Vec2::new(
            size.width as f32 / pixels_per_point,
            size.height as f32 / pixels_per_point,
        );

        // Track the window size (logical points) every frame so any exit path
        // (close button, quit, loop teardown) persists the latest size.
        app.set_window_size_points([size_points.x, size_points.y]);

        let _ = gl.context.make_current(&gl.surface);

        let quit = app.frame(
            painter,
            [size.width, size.height],
            size_points,
            pixels_per_point,
        );

        gl.surface.swap_buffers(&gl.context).expect("swap_buffers");

        if quit {
            app.on_exit();
            self.window.take();
            self.gl.take();
            self.painter.take();
            return;
        }

        // Continuous redraw throttled by vsync (SwapInterval::Wait).
        // VNC viewers are event-driven but also need periodic redraws for the
        // reconnect countdown; vsync keeps this cheap.
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    fn resize(&mut self, w: u32, h: u32) {
        let Some(gl) = self.gl.as_ref() else { return };
        gl.surface.resize(
            &gl.context,
            NonZeroU32::new(w.max(1)).unwrap(),
            NonZeroU32::new(h.max(1)).unwrap(),
        );
        if let Some(app) = self.app.as_mut() {
            app.redraw_requested = true;
        }
    }
}

impl ApplicationHandler for GuiHandler {
    #[allow(clippy::field_reassign_with_default)] // CLI overrides applied after construction
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return; // already running
        }
        // Load the config before window creation so the last window size can
        // be restored (clamped to sane bounds and the current monitor).
        let (cfg, cfg_warnings) = crate::profile::load();
        let [w, h] =
            crate::profile::restore_window_size(cfg.window_size, monitor_size_points(event_loop));
        let attrs = WindowAttributes::default()
            .with_title("GlintVNC")
            .with_inner_size(winit::dpi::LogicalSize::new(w, h))
            .with_min_inner_size(winit::dpi::LogicalSize::new(
                crate::profile::MIN_WINDOW_SIZE[0],
                crate::profile::MIN_WINDOW_SIZE[1],
            ));
        match GlState::create(event_loop, attrs) {
            Ok((window, gl)) => {
                let glow_ctx = unsafe {
                    egui_glow::glow::Context::from_loader_function(|symbol| {
                        let c_symbol = std::ffi::CString::new(symbol).expect("invalid proc name");
                        gl.gl_display.get_proc_address(&c_symbol)
                    })
                };
                let glow_ctx = Arc::new(glow_ctx);
                match egui_glow::Painter::new(Arc::clone(&glow_ctx), "", None, true) {
                    Ok(painter) => {
                        let egui_ctx = egui::Context::default();
                        install_japanese_font(&egui_ctx);
                        ui_theme::apply_modern_theme(&egui_ctx);
                        let net: NetHandle = net::spawn();
                        let store = secrets::PasswordStore::new();
                        let mut app = App::with_config(egui_ctx, net, store, cfg, cfg_warnings);
                        // Multi-window spawn / CLI preselection: choose the
                        // requested profile and optionally connect at once.
                        app.child_window = self.cli.child_window;
                        if let Some(name) = &self.cli.profile {
                            if app.cfg.profiles.iter().any(|p| &p.name == name) {
                                app.cfg.selected = Some(name.clone());
                            } else {
                                log::warn!(
                                    "--profile {name:?} not found; keeping default selection"
                                );
                            }
                        }
                        self.app = Some(app);
                        if self.cli.connect {
                            if let Some(app) = self.app.as_mut() {
                                app.connect_selected();
                            }
                        }
                        self.painter = Some(painter);
                        self.gl = Some(gl);
                        self.window = Some(window);
                        if let Some(w) = self.window.as_ref() {
                            w.request_redraw();
                        }
                    }
                    Err(e) => {
                        log::error!("painter init failed: {e}");
                        event_loop.exit();
                    }
                }
            }
            Err(e) => {
                log::error!("window/GL init failed: {e}");
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        if self.window.as_ref().map(|w| w.id()) != Some(window_id) {
            return;
        }
        // RedrawRequested needs exclusive access (painting) — handle first.
        if matches!(event, WindowEvent::RedrawRequested) {
            self.redraw();
            return;
        }
        let Some(app) = self.app.as_mut() else { return };
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor())
            .unwrap_or(1.0);

        match event {
            WindowEvent::CloseRequested => {
                app.on_exit();
                _event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                self.resize(size.width, size.height);
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // pixels_per_point is re-read from window.scale_factor() on
                // every redraw and fed to egui via ViewportInfo, so a DPI
                // change (monitor move / zoom) is picked up next frame; the
                // GL surface follows via the Resized event that winit sends.
                log::info!("scale factor changed: {scale_factor}");
                app.redraw_requested = true;
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    // PLAN: フォーカス喪失時にキー・マウス解放
                    app.on_focus_lost();
                } else {
                    app.on_focus_gained();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key_event(&event);
            }
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
                app.egui_events
                    .push(egui::Event::ModifiersChanged(app::to_egui_modifiers(
                        m.state(),
                    )));
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_cursor_pos = Some(position);
                let p = winit_to_egui_pos(position, scale);
                app.egui_events.push(egui::Event::PointerMoved(p));
            }
            WindowEvent::CursorLeft { .. } => {
                app.egui_events.push(egui::Event::PointerGone);
                // Stuck-button guard: the physical button release may happen
                // outside the window (winit delivers no event then), leaving
                // egui's `button_down` state stale — re-entering the window
                // would re-press the remote button. Synthesize releases for
                // every button still held; the app releases the remote mask
                // as soon as the pointer position is gone.
                for button in std::mem::take(&mut self.held_mouse_buttons) {
                    if let Some(b) = egui_button_from_mouse(button) {
                        let pos = self
                            .last_cursor_pos
                            .map(|p| winit_to_egui_pos(p, scale))
                            .unwrap_or_default();
                        app.egui_events.push(egui::Event::PointerButton {
                            pos,
                            button: b,
                            pressed: false,
                            modifiers: app::to_egui_modifiers(self.modifiers),
                        });
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // Track held buttons for the CursorLeft guard above.
                match state {
                    ElementState::Pressed => {
                        if !self.held_mouse_buttons.contains(&button) {
                            self.held_mouse_buttons.push(button);
                        }
                    }
                    ElementState::Released => {
                        self.held_mouse_buttons.retain(|&b| b != button);
                    }
                }
                let pos = self
                    .last_cursor_pos
                    .map(|p| winit_to_egui_pos(p, scale))
                    .unwrap_or_default();
                let egui_button = egui_button_from_mouse(button);
                if let Some(b) = egui_button {
                    app.egui_events.push(egui::Event::PointerButton {
                        pos,
                        button: b,
                        pressed: state == ElementState::Pressed,
                        modifiers: app::to_egui_modifiers(self.modifiers),
                    });
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (unit, delta) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        // ~50 points per notch (matches the VNC wheel notch).
                        (egui::MouseWheelUnit::Point, egui::vec2(x * 50.0, y * 50.0))
                    }
                    MouseScrollDelta::PixelDelta(d) => {
                        let s = scale;
                        (
                            egui::MouseWheelUnit::Point,
                            egui::vec2(d.x as f32 / s as f32, d.y as f32 / s as f32),
                        )
                    }
                };
                // VNC wheel (accumulated, consumed over the framebuffer view).
                app.on_wheel(delta.x, delta.y);
                // egui widgets (ScrollArea in 1:1 mode).
                app.egui_events.push(egui::Event::MouseWheel {
                    unit,
                    delta,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: app::to_egui_modifiers(self.modifiers),
                });
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                app.on_ime_commit(&text);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(app) = self.app.as_ref() {
            if app.quit_requested {
                _event_loop.exit();
                return;
            }
        }
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(app) = self.app.as_mut() {
            app.on_exit();
        }
    }
}

fn winit_to_egui_pos(p: winit::dpi::PhysicalPosition<f64>, scale: f64) -> egui::Pos2 {
    egui::pos2(p.x as f32 / scale as f32, p.y as f32 / scale as f32)
}

/// Size of the startup monitor in logical points (for clamping the restored
/// window size). None when no monitor is reported.
fn monitor_size_points(event_loop: &ActiveEventLoop) -> Option<[f64; 2]> {
    let monitor = event_loop
        .primary_monitor()
        .or_else(|| event_loop.available_monitors().next())?;
    let size = monitor.size();
    let scale = monitor.scale_factor();
    if scale <= 0.0 || size.width == 0 || size.height == 0 {
        return None;
    }
    Some([size.width as f64 / scale, size.height as f64 / scale])
}

/// egui's bundled fonts have no CJK glyphs; load a Japanese system font as a
/// fallback so the (Japanese) UI is readable. Silently skipped when none of
/// the common Debian font paths exists.
fn install_japanese_font(ctx: &egui::Context) {
    const CANDIDATES: &[&str] = &[
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-DemiLight.ttc",
        "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
        "/usr/share/fonts/truetype/vlgothic/VL-Gothic-Regular.ttf",
        "/usr/share/fonts/truetype/takao-gothic/TakaoGothic.ttf",
        "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf",
    ];
    for path in CANDIDATES {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        ctx.add_font(egui::FontInsert {
            name: format!("cjk-{}", path.rsplit('/').next().unwrap_or("font")),
            data: egui::FontData::from_owned(bytes), // face index 0
            families: vec![
                egui::InsertFontFamily {
                    family: egui::FontFamily::Proportional,
                    priority: egui::FontPriority::Lowest,
                },
                egui::InsertFontFamily {
                    family: egui::FontFamily::Monospace,
                    priority: egui::FontPriority::Lowest,
                },
            ],
        });
        log::info!("CJK fallback font loaded: {path}");
        return;
    }
    log::warn!("no Japanese system font found; UI may render CJK text as boxes");
}

fn named_to_egui(n: &NamedKey) -> Option<egui::Key> {
    use egui::Key as K;
    use NamedKey as N;
    Some(match n {
        N::Enter => K::Enter,
        N::Tab => K::Tab,
        N::ArrowDown => K::ArrowDown,
        N::ArrowLeft => K::ArrowLeft,
        N::ArrowRight => K::ArrowRight,
        N::ArrowUp => K::ArrowUp,
        N::End => K::End,
        N::Home => K::Home,
        N::PageDown => K::PageDown,
        N::PageUp => K::PageUp,
        N::Backspace => K::Backspace,
        N::Delete => K::Delete,
        N::Insert => K::Insert,
        N::Escape => K::Escape,
        N::Space => K::Space,
        N::F1 => K::F1,
        N::F2 => K::F2,
        N::F3 => K::F3,
        N::F4 => K::F4,
        N::F5 => K::F5,
        N::F6 => K::F6,
        N::F7 => K::F7,
        N::F8 => K::F8,
        N::F9 => K::F9,
        N::F10 => K::F10,
        N::F11 => K::F11,
        N::F12 => K::F12,
        N::F13 => K::F13,
        N::F14 => K::F14,
        N::F15 => K::F15,
        N::F16 => K::F16,
        N::F17 => K::F17,
        N::F18 => K::F18,
        N::F19 => K::F19,
        N::F20 => K::F20,
        N::F21 => K::F21,
        N::F22 => K::F22,
        N::F23 => K::F23,
        N::F24 => K::F24,
        N::PrintScreen => K::PrintScreen,
        N::ScrollLock => K::ScrollLock,
        N::Pause => K::Pause,
        N::NumLock => K::NumLock,
        N::ContextMenu => K::Menu,
        _ => return None,
    })
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> CliOptions {
        parse_cli_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn defaults_are_plain() {
        assert_eq!(parse(&[]), CliOptions::default());
    }

    #[test]
    fn child_window_spawn_arguments() {
        // Exactly what App::spawn_new_window passes.
        let o = parse(&["--child-window", "--profile", "real108", "--connect"]);
        assert_eq!(o.profile.as_deref(), Some("real108"));
        assert!(o.connect && o.child_window);
    }

    #[test]
    fn profile_equals_form_and_unknown_args() {
        let o = parse(&["--appimage-extract", "--profile=office pc", "--verbose"]);
        assert_eq!(o.profile.as_deref(), Some("office pc"));
        assert!(!o.connect && !o.child_window);
    }

    #[test]
    fn help_and_version_flags() {
        let o = parse(&["--help"]);
        assert!(o.help && !o.version);
        let o = parse(&["-V"]);
        assert!(o.version && !o.help);
        let o = parse(&["--profile", "x", "--connect"]);
        assert!(!o.help && !o.version && o.connect);
    }

    #[test]
    fn trailing_profile_without_value_is_ignored() {
        let o = parse(&["--connect", "--profile"]);
        assert_eq!(o.profile, None);
        assert!(o.connect);
    }
}
