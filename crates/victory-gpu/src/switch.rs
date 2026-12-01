//! The `VICTORY_*` on/off switches (`toggled!`).

/// A switch that is on unless its variable is `0`, read once.
#[macro_export]
#[doc(hidden)]
macro_rules! toggled {
    ($name:literal) => {{
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os($name).is_none_or(|v| v != "0"))
    }};
}
