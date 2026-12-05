//! The SSH module: Profiles, Terminals and Files (SFTP), and the connect flow
//! they share. A later module (Kubernetes, Kibana) gets its own folder beside
//! this one and its own place on the rail, below the divider.

pub mod connect_failed;
pub mod connecting;
pub mod profiles;
pub mod session;
pub mod sftp;
pub mod terminals;
