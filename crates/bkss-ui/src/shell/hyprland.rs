use super::declaration::{Bar, Overlay, ShellSurface};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HyprlandConfigError {
    InvalidNamespace { namespace: String },
    GlassWithBackdrop { namespace: String },
    ConflictingNamespace { namespace: String },
}

impl std::fmt::Display for HyprlandConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidNamespace { namespace } => write!(
                f,
                "invalid Hyprland namespace {namespace:?}: expected a nonempty name without wildcards or control characters"
            ),
            Self::GlassWithBackdrop { namespace } => write!(
                f,
                "Glass cannot be used with dismiss_on_backdrop for namespace {namespace:?}"
            ),
            Self::ConflictingNamespace { namespace } => {
                write!(f, "conflicting Hyprland rules for namespace {namespace:?}")
            }
        }
    }
}

impl std::error::Error for HyprlandConfigError {}

impl AsRef<ShellSurface> for ShellSurface {
    fn as_ref(&self) -> &ShellSurface {
        self
    }
}

impl AsRef<ShellSurface> for Bar {
    fn as_ref(&self) -> &ShellSurface {
        &self.0
    }
}

impl AsRef<ShellSurface> for Overlay {
    fn as_ref(&self) -> &ShellSurface {
        &self.0
    }
}

pub fn hyprland_config<'a, T: AsRef<ShellSurface> + 'a>(
    surfaces: impl IntoIterator<Item = &'a T>,
) -> Result<String, HyprlandConfigError> {
    let mut declarations = BTreeMap::<&str, (bool, bool)>::new();
    for surface in surfaces.into_iter().map(AsRef::as_ref) {
        let namespace = surface.namespace_value();
        if namespace.is_empty() || namespace == "*" || namespace.chars().any(char::is_control) {
            return Err(HyprlandConfigError::InvalidNamespace {
                namespace: namespace.to_owned(),
            });
        }
        if surface.glass && surface.backdrop {
            return Err(HyprlandConfigError::GlassWithBackdrop {
                namespace: namespace.to_owned(),
            });
        }
        let intent = (surface.glass, surface.no_native_animation);
        if let Some(previous) = declarations.insert(namespace, intent)
            && previous != intent
        {
            return Err(HyprlandConfigError::ConflictingNamespace {
                namespace: namespace.to_owned(),
            });
        }
    }

    let mut config = String::new();
    let glass: Vec<_> = declarations
        .iter()
        .filter(|(_, (glass, _))| *glass)
        .map(|(namespace, _)| *namespace)
        .collect();
    if !glass.is_empty() {
        config.push_str("do\n    local hg = assert(hl.plugin.hyprglass, \"BKSS requires Hyprglass; load a compatible plugin before this configuration\")\n");
        for namespace in glass {
            config.push_str(&format!(
                "    hg.layer({}, {{\n        preset = \"pomme\",\n        mask_mode = \"contour\",\n        mask_threshold = 0.1,\n        live_resample = true,\n    }})\n",
                lua_string(namespace)
            ));
        }
        config.push_str("    hg.config({ layers = { enabled = true } })\nend\n");
    }
    for (namespace, (_, no_anim)) in declarations {
        if no_anim {
            let pattern = format!("^{}$", regex_escape(namespace));
            config.push_str(&format!(
                "hl.layer_rule({{\n    match = {{ namespace = {} }},\n    no_anim = true,\n}})\n",
                lua_string(&pattern)
            ));
        }
    }
    Ok(config)
}

fn regex_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if r"\.+*?()|[]{}^$".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn lua_string(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            character if character.is_control() => {
                for byte in character.to_string().bytes() {
                    quoted.push_str(&format!("\\{byte:03}"));
                }
            }
            character => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_registers_only_explicit_glass_and_exact_animation_selectors() {
        let target = ShellSurface::new()
            .namespace(r#"panel.[a]"#)
            .glass()
            .no_native_animation();
        let plain = ShellSurface::new().namespace("plain");
        let rendered = hyprland_config([&target, &plain]).unwrap();
        assert!(rendered.contains(r#"hg.layer("panel.[a]", {"#));
        assert!(rendered.contains("hg.config({ layers = { enabled = true } })"));
        assert!(rendered.contains(r#"namespace = "^panel\\.\\[a\\]$""#));
        assert!(!rendered.contains(r#"hg.layer("plain""#));
        assert!(!rendered.contains("window_rule"));
    }

    #[test]
    fn identical_intents_deduplicate_but_conflicting_intents_report_namespace() {
        let first = ShellSurface::new().namespace("same").glass();
        let second = first.clone();
        let rendered = hyprland_config([&first, &second]).unwrap();
        assert_eq!(rendered.matches("hg.layer(\"same\"").count(), 1);
        let plain = ShellSurface::new().namespace("same");
        let error = hyprland_config([&first, &plain]).unwrap_err();
        assert_eq!(
            error,
            HyprlandConfigError::ConflictingNamespace {
                namespace: "same".to_owned()
            }
        );
    }

    #[test]
    fn validates_every_declaration_and_backdrop_even_without_effect_flags() {
        let good = ShellSurface::new().namespace("good");
        let invalid = ShellSurface::new().namespace("bad\nname");
        assert_eq!(
            hyprland_config([&good, &invalid]).unwrap_err(),
            HyprlandConfigError::InvalidNamespace {
                namespace: "bad\nname".to_owned()
            }
        );
        let backdrop = Overlay::new()
            .namespace("modal")
            .glass()
            .dismiss_on_backdrop();
        assert_eq!(
            hyprland_config([&backdrop]).unwrap_err(),
            HyprlandConfigError::GlassWithBackdrop {
                namespace: "modal".to_owned()
            }
        );
        for namespace in ["", "*", "with\0nul", "line\ttab"] {
            let invalid = ShellSurface::new().namespace(namespace);
            assert_eq!(
                hyprland_config([&invalid]).unwrap_err(),
                HyprlandConfigError::InvalidNamespace {
                    namespace: namespace.to_owned()
                }
            );
        }
    }

    #[test]
    fn plain_backdrop_and_plain_overlay_share_namespace_with_unrelated_glass() {
        let backdrop = Overlay::new().namespace("shared").dismiss_on_backdrop();
        let plain = Overlay::new().namespace("shared");
        let glass = ShellSurface::new().namespace("glass-target").glass();

        let rendered = hyprland_config(vec![backdrop.as_ref(), plain.as_ref(), &glass]).unwrap();
        assert_eq!(rendered.matches("hg.layer(").count(), 1);
        assert!(rendered.contains(r#"hg.layer("glass-target", {"#));
        assert!(!rendered.contains(r#"hg.layer("shared""#));
    }

    #[test]
    fn no_animation_alone_does_not_require_hyprglass() {
        let plain = ShellSurface::new().namespace("plain").no_native_animation();
        let rendered = hyprland_config([&plain]).unwrap();
        assert!(rendered.contains("no_anim = true"));
        assert!(!rendered.contains("hyprglass"));
    }
}
