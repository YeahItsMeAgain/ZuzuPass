//! Tauri command surface, grouped by area: `auth` (scan helpers +
//! login), `profiles` (saved buses + active-ticket persistence),
//! `routes` (official route picker), `diag` (diagnostics journal,
//! probes, ZIP export), and `tickets` (approval + createRide flow).

pub mod auth;
pub mod diag;
pub mod profiles;
pub mod routes;
pub mod tickets;
