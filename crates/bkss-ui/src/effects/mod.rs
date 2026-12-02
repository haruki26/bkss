//! Glass effects for GPUI content.
//!
//! A paint-only Glass decoration element using core's renderer:
//!
//! ```
//! use bkss_ui::effects::GlassDecoration;
//! use gpui::prelude::*;
//!
//! let card = GlassDecoration::new().rounded_xl().p_4().child("Content");
//! ```
//!
//! Decoration settings, including its radius, belong to `GlassStyle`; GPUI
//! container styles do not replace them. For custom or reactive decoration,
//! retain [`MountedGlassDecoration`] in the owning view and call its `element`
//! method on every render:
//!
//! ```
//! use bkss_ui::effects::{GlassState, GlassStyle, MountedGlassDecoration};
//! use gpui::{Context, prelude::*};
//!
//! struct Content { glass: MountedGlassDecoration }
//! impl Content {
//!     fn new(cx: &mut Context<Self>) -> Self {
//!         Self { glass: MountedGlassDecoration::new(GlassStyle::default(), cx) }
//!     }
//!
//!     fn content(&self, cx: &Context<Self>) -> impl gpui::IntoElement {
//!         self.glass.element(GlassState::default(), cx).p_4().child("Content")
//!     }
//! }
//! ```
//!
//! Both routes use core's renderer. GPUI draws decoration and content;
//! background blur/refraction requires externally configured Hyprglass.
//! Independent per-card background sampling or intensity is not promised.

pub use bkss_core::{
    Glass as MountedGlassDecoration, GlassBorder, GlassColor, GlassElement as GlassDecoration,
    GlassInnerEffect, GlassOpacity, GlassPatch, GlassRadius, GlassRim, GlassState, GlassStyle,
    GlassStyleError, GlassValue,
};
