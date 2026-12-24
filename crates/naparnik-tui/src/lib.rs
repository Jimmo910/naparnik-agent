//! Terminal UI of naparnik: the app state machine and its live
//! viewport ([`app`]), the terminal and the event loop ([`terminal`]), the streaming markdown
//! renderer ([`markdown`]) for assistant text, the input field ([`input`]).

pub mod app;
pub mod host;
pub mod input;
pub mod markdown;
mod marks;
pub mod notify;
pub mod stall;
pub mod terminal;
mod text;
mod theme;
mod ticker;

pub use app::{App, AppEffect, AppInput, AppOptions, draw};
pub use terminal::{Exit, TuiOptions, run};
