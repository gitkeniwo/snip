mod badge;
mod diff_view;
mod render;
mod text;

pub use badge::{SubscriptionBadge, compute, compute_all, glyph};
pub use diff_view::DiffView;
pub use render::draw_subscribe;

#[cfg(all(test, unix))]
mod flow_tests;
#[cfg(test)]
mod tests;
