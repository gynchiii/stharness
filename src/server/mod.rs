//! The HTTP and SSE transport. One method-and-pattern handler wrapped by the
//! same checks: panic recovery, request log, origin check and auth.

pub mod hub;
pub mod routes;
pub mod server;

pub use hub::Hub;
pub use server::Server;
