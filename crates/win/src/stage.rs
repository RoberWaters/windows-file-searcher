//! Composición de la ventana: sombra, fondo desenfocado y contenido, todo
//! recortado con esquinas redondeadas.
//!
//! El contenido es una cadena de intercambio de tamaño fijo. Cambiar la altura
//! solo mueve el recorte, sin volver a reservar memoria de vídeo.

use crate::desktop::Window;
use windows::System::DispatcherQueueController;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionRoundedRectangleGeometry, CompositionStretch, Compositor, ContainerVisual,
    DropShadow, SpriteVisual,
};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};
use windows::Win32::System::WinRT::Composition::{ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::core::{BOOL, IUnknown, Interface, Result};
use windows_numerics::{Vector2, Vector3};

pub struct Stage {
    compositor: Compositor,
    /// Mantiene unida la escena a la ventana.
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    shadow: SpriteVisual,
    drop: DropShadow,
    backdrop: SpriteVisual,
    content: SpriteVisual,
    shape: CompositionRoundedRectangleGeometry,
    can_blur: bool,
    /// El último en soltarse: la composición lo necesita.
    _queue: DispatcherQueueController,
}

impl Stage {
    pub fn new(w: Window) -> Result<Self> {
        let options = DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        };
        // SAFETY: `options` está completo y declara su tamaño.
        let queue = unsafe { CreateDispatcherQueueController(options)? };
        let compositor = Compositor::new()?;
        let interop: ICompositorDesktopInterop = compositor.cast()?;
        // SAFETY: si la ventana no es válida, falla.
        let target = unsafe { interop.CreateDesktopWindowTarget(w.raw(), true)? };

        let on = BOOL::from(true);
        // SAFETY: el atributo es un BOOL y se indica su tamaño. Windows 10 no lo
        // conoce y falla: allí el fondo es opaco.
        let can_blur = unsafe {
            DwmSetWindowAttribute(
                w.raw(),
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const on).cast(),
                size_of::<BOOL>() as u32,
            )
        }
        .is_ok();

        let root = compositor.CreateContainerVisual()?;
        let shadow = compositor.CreateSpriteVisual()?;
        let drop = compositor.CreateDropShadow()?;
        drop.SetColor(Color {
            A: 255,
            R: 0,
            G: 0,
            B: 0,
        })?;
        shadow.SetShadow(&drop)?;

        let panel = compositor.CreateContainerVisual()?;
        let shape = compositor.CreateRoundedRectangleGeometry()?;
        panel.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
        panel.SetRelativeSizeAdjustment(Vector2 { x: 1.0, y: 1.0 })?;
        let backdrop = compositor.CreateSpriteVisual()?;
        backdrop.SetRelativeSizeAdjustment(Vector2 { x: 1.0, y: 1.0 })?;
        if can_blur {
            backdrop.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
        }
        let content = compositor.CreateSpriteVisual()?;

        panel.Children()?.InsertAtTop(&backdrop)?;
        panel.Children()?.InsertAtTop(&content)?;
        root.Children()?.InsertAtTop(&shadow)?;
        root.Children()?.InsertAtTop(&panel)?;
        target.SetRoot(&root)?;
        Ok(Stage {
            compositor,
            _target: target,
            root,
            shadow,
            drop,
            backdrop,
            content,
            shape,
            can_blur,
            _queue: queue,
        })
    }

    /// Usa como contenido una cadena de intercambio del tamaño indicado.
    pub fn set_content(&self, chain: &IUnknown, width: f32, height: f32) -> Result<()> {
        let interop: ICompositorInterop = self.compositor.cast()?;
        // SAFETY: si el objeto no es una cadena de intercambio, falla.
        let surface = unsafe { interop.CreateCompositionSurfaceForSwapChain(chain)? };
        let brush = self.compositor.CreateSurfaceBrushWithSurface(&surface)?;
        brush.SetStretch(CompositionStretch::None)?;
        self.content.SetBrush(&brush)?;
        self.content.SetSize(Vector2 {
            x: width,
            y: height,
        })
    }

    /// Coloca el panel, en píxeles, a `margin` de los bordes de la ventana.
    pub fn arrange(&self, margin: f32, width: f32, height: f32, scale: f32) -> Result<()> {
        let (size, radius) = (
            Vector2 {
                x: width,
                y: height,
            },
            RADIUS * scale,
        );
        self.root.SetOffset(Vector3 {
            x: margin,
            y: margin,
            z: 0.0,
        })?;
        self.root.SetSize(size)?;
        self.shape.SetSize(size)?;
        self.shape.SetCornerRadius(Vector2 {
            x: radius,
            y: radius,
        })?;
        // Algo menor que el panel, para que no asome por las esquinas.
        let inset = radius / 2.0;
        self.shadow.SetOffset(Vector3 {
            x: inset,
            y: inset,
            z: 0.0,
        })?;
        self.shadow.SetSize(Vector2 {
            x: (width - radius).max(0.0),
            y: (height - radius).max(0.0),
        })?;
        self.drop.SetBlurRadius(44.0 * scale)?;
        self.drop.SetOffset(Vector3 {
            x: 0.0,
            y: 14.0 * scale,
            z: 0.0,
        })
    }

    /// Activa el desenfoque si se puede y devuelve si ha quedado activo.
    pub fn blur(&self, wanted: bool, dark: bool) -> Result<bool> {
        let on = wanted && self.can_blur;
        self.backdrop.SetIsVisible(on)?;
        self.drop.SetOpacity(if dark { 0.6 } else { 0.35 })?;
        Ok(on)
    }
}

/// Radio de las esquinas, en unidades independientes de la escala.
pub const RADIUS: f32 = 24.0;
