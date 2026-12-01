mod app;
mod apps;
mod connect;
mod demo;
mod dialogs;
mod editors;
mod files;
mod find_bar;
mod form_widgets;
mod icons;
mod keychain;
mod local_fs;
mod profile_form;
mod profile_panel;
mod profiles;
mod profiles_view;
mod runtime;
mod sftp_view;
mod ssh_flow;
mod status_footer;
mod store;
mod text_diff;
mod text_input;
mod transfer_run;
mod transfers;
mod workspace;

fn main() {
    app::run();
}
