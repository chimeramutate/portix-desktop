//! SSH: profiles (SSH and SFTP only), the profile form and the connect rules.
//! Kubernetes, Kibana and later modules keep their own settings next to this
//! folder, never in a profile.

pub mod connect;
pub mod import_formats;
pub mod profile_file;
pub mod profile_form;
pub mod profiles;
pub mod split;
