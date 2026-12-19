use super::*;

impl Workspace {
    pub(crate) fn render_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let panel = self.panel.as_ref()?;
        let draft = panel.current(cx);
        let editing = panel.editing.clone();
        let muted = |s: String| div().text_xs().text_color(rgb(p.muted)).child(s);
        let row = || div().flex().flex_wrap().gap_1();
        let rule = || div().h(px(1.)).flex_none().bg(rgb(p.border));

        // Identity
        let group_chips = row().children(self.groups().into_iter().enumerate().map(|(ix, (g, _))| {
            let input = panel.inputs.group.clone();
            suggestion(p, ("group-suggest", ix), &g, g == draft.group).on_click(cx.listener(
                move |_, _: &ClickEvent, _, cx| {
                    input.update(cx, |i, cx| {
                        i.set_text(&g);
                        cx.notify();
                    })
                },
            ))
        }));
        let set_tags = |tags: Vec<String>, input: &Entity<TextInput>, cx: &mut App| {
            input.update(cx, |i, cx| {
                i.set_text(&tags.join(", "));
                cx.notify();
            })
        };
        let tag_chips = row().children(draft.tags.iter().enumerate().map(|(ix, t)| {
            let (input, tags, t) = (panel.inputs.tags.clone(), draft.tags.clone(), t.clone());
            let remove = on(cx, move |_, _, cx| set_tags(tags.iter().filter(|x| **x != t).cloned().collect(), &input, cx));
            chip(p, ("tag", ix), &draft.tags[ix], Some(Box::new(remove)))
        }));
        let mut others: Vec<String> = Vec::new();
        for t in self.profiles.iter().filter(|x| Some(&x.id) != editing.as_ref()).flat_map(|x| &x.tags) {
            if !draft.tags.contains(t) && !others.contains(t) {
                others.push(t.clone());
            }
        }
        let tag_suggest = row().children(others.into_iter().enumerate().map(|(ix, t)| {
            let input = panel.inputs.tags.clone();
            suggestion(p, ("tag-suggest", ix), &t, false).on_click(cx.listener(
                move |_, _: &ClickEvent, _, cx| {
                    input.update(cx, |i, cx| {
                        let text = i.text();
                        i.set_text(&if text.trim().is_empty() { t.clone() } else { format!("{text}, {t}") });
                        cx.notify();
                    })
                },
            ))
        }));
        let identity = section(p, "Identity", "How the profile shows in the list.")
            .gap_3()
            .child(field(p, "Name", panel.inputs.name.clone().into_any_element()))
            .child(field(p, "Group", panel.inputs.group.clone().into_any_element()).child(group_chips))
            .child(
                field(p, "Tags", panel.inputs.tags.clone().into_any_element())
                    .child(muted("Separate tags with commas.".into()))
                    .child(tag_chips)
                    .child(tag_suggest),
            )
            .child(field(
                p,
                "Color",
                swatches(p, &draft.color, on_arg(cx, |this, name: &'static str, _, cx| this.edit_panel(cx, |p| p.draft.color = name.into()))).into_any_element(),
            ));

        let endpoint = section(p, "Endpoint", "Where to connect.")
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field(p, "Host", panel.inputs.host.clone().into_any_element()).flex_1().min_w_0())
                    .child(field(p, "Port", panel.inputs.port.clone().into_any_element()).w(px(84.)).flex_none()),
            )
            .child(field(p, "Username", panel.inputs.username.clone().into_any_element()));

        // Authentication
        let is_pw = draft.auth == AuthMethod::Password;
        let auth_toggle = segmented(
            p,
            "auth",
            &["SSH Key", "Password"],
            is_pw as usize,
            on_arg(cx, |this, ix: usize, _, cx| {
                this.edit_panel(cx, |p| {
                    p.draft.auth = if ix == 1 { AuthMethod::Password } else { AuthMethod::SshKey };
                    p.open_dropdown = None;
                })
            }),
        );
        let mut auth = section(p, "Authentication", "How Portix signs in.").gap_3().child(auth_toggle);
        if is_pw {
            let show_hint = panel.had_saved && panel.inputs.password.read(cx).is_empty();
            let input = div().relative().child(panel.inputs.password.clone()).when(show_hint, |d| {
                // Drawn over the empty input; it has no hitbox, so clicks reach the input.
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .px_2()
                        .py(px(7.))
                        .text_sm()
                        .text_color(rgb(p.muted))
                        .child("Saved. Leave empty to keep it."),
                )
            });
            auth = auth.child(field(p, "Password", input.into_any_element()));
        } else {
            let mut keys = vec![String::new()];
            keys.extend(panel.keypairs.iter().cloned());
            if !keys.contains(&draft.key_path) {
                keys.push(draft.key_path.clone());
            }
            let label = |k: &str| if k.is_empty() { "ssh-agent (no key file)".to_owned() } else { k.to_owned() };
            let key_dropdown = dropdown(
                p,
                "key",
                &label(&draft.key_path),
                panel.open_dropdown == Some("key"),
                keys.iter().map(|k| label(k)).collect(),
                on(cx, |this, _, cx| this.toggle_dropdown("key", cx)),
                on_arg(cx, move |this, ix: usize, _, cx| {
                    let k = keys[ix].clone();
                    this.edit_panel(cx, |p| {
                        p.draft.key_path = k;
                        p.open_dropdown = None;
                    })
                }),
            );
            let key_buttons = div()
                .flex()
                .gap_2()
                .child(button(p, "browse", "Browse\u{2026}", false).on_click(cx.listener(|this, _, w, cx| this.panel_browse(w, cx))))
                .child(
                    button(p, "generate", "Generate ed25519", false)
                        .on_click(cx.listener(|this, _, _, cx| this.panel_open_generate(cx))),
                );
            auth = auth.child(field(p, "Key", key_dropdown.into_any_element())).child(key_buttons);
            if let Some(form) = &panel.generate {
                auth = auth.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .child(field(p, "File name in ~/.ssh", form.name.clone().into_any_element()))
                        .child(field(p, "Comment", form.comment.clone().into_any_element()))
                        .child(field(p, "Passphrase (optional)", form.passphrase.clone().into_any_element()))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button(p, "generate-cancel", "Cancel", false)
                                        .on_click(cx.listener(|this, _, _, cx| this.panel_close_generate(cx))),
                                )
                                .child(
                                    button(p, "generate-run", "Create key", true)
                                        .on_click(cx.listener(|this, _, w, cx| this.panel_generate(w, cx))),
                                ),
                        ),
                );
            }
        }
        let jumps: Vec<(String, String)> = jump_options(editing.as_deref(), &self.profiles)
            .into_iter()
            .map(|x| (x.id.clone(), x.name.clone()))
            .collect();
        let jump_label = jumps
            .iter()
            .find(|(id, _)| *id == draft.jump_id)
            .map_or_else(|| if draft.jump_id.is_empty() { "None (direct)".into() } else { draft.jump_id.clone() }, |(_, n)| n.clone());
        let mut jump_names = vec!["None (direct)".to_owned()];
        jump_names.extend(jumps.iter().map(|(_, n)| n.clone()));
        auth = auth.child(field(
            p,
            "Jump host",
            dropdown(
                p,
                "jump",
                &jump_label,
                panel.open_dropdown == Some("jump"),
                jump_names,
                on(cx, |this, _, cx| this.toggle_dropdown("jump", cx)),
                on_arg(cx, move |this, ix: usize, _, cx| {
                    let id = if ix == 0 { String::new() } else { jumps[ix - 1].0.clone() };
                    this.edit_panel(cx, |p| {
                        p.draft.jump_id = id;
                        p.open_dropdown = None;
                    })
                }),
            )
            .into_any_element(),
        ));

        // Terminal colors: the theme in use, a click away from the list of all.
        let row = crate::features::ssh::terminals::themes::theme_row;
        let chosen = self.all_themes().find(|t| t.name == draft.terminal_theme);
        let current = match chosen {
            Some(t) => row(("profile-theme", 0), &t, t.name.into(), Some("Change".into()), false, p),
            None => row(("profile-theme", 0), &self.theme, "App theme".into(), Some(format!("{} \u{b7} Change", self.theme.name)), false, p),
        }
        .border_1()
        .border_color(rgb(p.border))
        .child(gpui::img(crate::ui::icons::glyph(crate::ui::icons::Glyph::ArrowRight, p.muted)).size(px(18.)).flex_none())
        .on_click(cx.listener(|this, _, _, cx| this.edit_panel(cx, |p| p.theme_list = true)));
        let terminal = section(p, "Terminal", "Background and text colors for this server's terminals.").child(current);
        let theme_list = panel.theme_list.then(|| {
            let pick = |name: String| cx.listener(move |this, _: &ClickEvent, _, cx| {
                let name = name.clone();
                this.edit_panel(cx, move |p| {
                    p.draft.terminal_theme = name;
                    p.theme_list = false;
                })
            });
            let back = div()
                .id("theme-list-back")
                .tab_index(0)
                .flex()
                .items_center()
                .gap_2()
                .pb_2()
                .cursor_pointer()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .rounded(px(6.))
                .focus(|f| f.bg(rgb(p.surface_dark)))
                .child(gpui::img(crate::ui::icons::glyph(crate::ui::icons::Glyph::ArrowBack, p.text)).size(px(18.)))
                .child("Terminal theme")
                .on_click(cx.listener(|this, _, _, cx| this.edit_panel(cx, |p| p.theme_list = false)));
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(back)
                .child(
                    row(("profile-theme", 0), &self.theme, "App theme".into(), Some(format!("{}, changes with the footer picker", self.theme.name)), draft.terminal_theme.is_empty(), p)
                        .on_click(pick(String::new())),
                )
                .children(self.all_themes().enumerate().map(|(ix, t)| {
                    let note = if t.is_light() { "Light" } else { "Dark" };
                    row(("profile-theme", ix + 1), &t, t.name.into(), Some(note.into()), draft.terminal_theme == t.name, p).on_click(pick(t.name.into()))
                }))
        });

        let advanced = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id("advanced")
                    .tab_index(0)
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .rounded(px(6.))
                    .focus(|f| f.bg(rgb(p.surface_dark)))
                    .flex()
                    .items_center()
                    .child(gpui::img(crate::ui::icons::glyph(if panel.advanced { crate::ui::icons::Glyph::ArrowDropDown } else { crate::ui::icons::Glyph::ArrowRight }, p.text)).size(px(16.)))
                    .child("Advanced")
                    .on_click(cx.listener(|this, _, _, cx| this.edit_panel(cx, |p| p.advanced = !p.advanced))),
            )
            .when(panel.advanced, |d| {
                d.child(field(p, "Startup command", panel.inputs.startup_command.clone().into_any_element()))
                    .child(field(p, "Font size", panel.inputs.font_size.clone().into_any_element()))
                    .child(checkbox(
                        p,
                        "forward-agent",
                        "Forward SSH agent",
                        draft.forward_agent,
                        on(cx, |this, _, cx| this.edit_panel(cx, |p| p.draft.forward_agent ^= true)),
                    ))
                    // Extensions that run commands over SSH get this server only when ticked here.
                    .children(
                        self.extensions
                            .installed
                            .iter()
                            .filter(|i| i.enabled && i.manifest.capabilities.iter().any(|c| matches!(c, portix_extension::manifest::Capability::SshExec { .. })))
                            .map(|i| {
                                let id = i.manifest.id.clone();
                                checkbox(
                                    p,
                                    &format!("ext-allow-{id}"),
                                    &format!("{} may run its commands here", i.manifest.name),
                                    draft.extensions.contains(&id),
                                    on(cx, move |this, _, cx| {
                                        let id = id.clone();
                                        this.edit_panel(cx, move |p| match p.draft.extensions.iter().position(|e| *e == id) {
                                            Some(ix) => drop(p.draft.extensions.remove(ix)),
                                            None => p.draft.extensions.push(id),
                                        })
                                    }),
                                )
                            }),
                    )
            });

        // Picked from New profile's menu; fixed from then on.
        let type_field = div()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .py(px(7.))
            .child(gpui::img(crate::ui::icons::glyph(panel.kind.glyph(), p.accent)).size(px(18.)).flex_none())
            .child(panel.kind.label())
            .into_any_element();
        let type_row = field(p, "Type", type_field);

        let secret_input = |label: &'static str, cx: &mut Context<Self>| {
            let show_hint = panel.had_saved && panel.inputs.password.read(cx).is_empty();
            let input = div().relative().child(panel.inputs.password.clone()).when(show_hint, |d| {
                d.child(div().absolute().top_0().left_0().px_2().py(px(7.)).text_sm().text_color(rgb(p.muted)).child("Saved. Leave empty to keep it."))
            });
            field(p, label, input.into_any_element())
        };
        let (store_where, store_auth) = match panel.kind {
            Type::Ssh => (None, None),
            Type::S3 => (
                Some(
                    section(p, "Endpoint", "Where the buckets are.")
                        .gap_3()
                        .child(field(p, "Endpoint URL", panel.inputs.endpoint.clone().into_any_element()).child(muted("Leave empty for AWS. MinIO, R2 and others: their https:// address.".into())))
                        .child(field(p, "Region", panel.inputs.region.clone().into_any_element()).child(muted("us-east-1 works for most services that are not AWS.".into())))
                        .child(field(p, "Bucket", panel.inputs.bucket.clone().into_any_element()).child(muted("Leave empty to show every bucket the key can list.".into())))
                        .child(checkbox(
                            p,
                            "path-style",
                            "Path-style addresses (MinIO and most self-hosted)",
                            panel.path_style,
                            on(cx, |this, _, cx| this.edit_panel(cx, |p| p.path_style ^= true)),
                        )),
                ),
                Some(
                    section(p, "Authentication", "The key is saved in the Keychain.")
                        .gap_3()
                        .child(field(p, "Access key ID", panel.inputs.username.clone().into_any_element()))
                        .child(secret_input("Secret access key", cx)),
                ),
            ),
            Type::WebDav => (
                Some(
                    section(p, "Endpoint", "The WebDAV folder to open.")
                        .gap_3()
                        .child(field(p, "URL", panel.inputs.url.clone().into_any_element()).child(muted("For example https://cloud.example.com/remote.php/dav/files/me".into()))),
                ),
                Some(
                    section(p, "Authentication", "The password is saved in the Keychain.")
                        .gap_3()
                        .child(field(p, "Username", panel.inputs.username.clone().into_any_element()))
                        .child(secret_input("Password", cx)),
                ),
            ),
        };
        let is_storage = panel.kind != Type::Ssh;

        let bar = panel.confirm.as_ref().map(|c| {
            let (text, yes, no) = match c {
                Confirm::Discard { .. } => ("Unsaved changes.".to_owned(), "Discard", "Keep editing"),
                Confirm::Delete => {
                    let name = self.profiles.iter().find(|x| Some(&x.id) == editing.as_ref()).map_or("", |x| &x.name);
                    (format!("Delete {name}?"), "Delete", "Cancel")
                }
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .p_3()
                .border_b_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface_dark))
                .child(div().flex_1().text_sm().child(text))
                // Both answers throw something away: red, not the accent.
                .child(danger_button(p, "confirm-yes", yes).on_click(cx.listener(|this, _, w, cx| {
                    let Some(panel) = this.panel.as_mut().filter(|p| !p.busy) else { return };
                    match panel.confirm.take() {
                        Some(Confirm::Discard { then: Some(then) }) => this.open_panel(then, w, cx),
                        Some(Confirm::Discard { then: None }) => this.close_panel(w, cx),
                        Some(Confirm::Delete) => this.panel_delete_confirmed(w, cx),
                        None => {}
                    }
                })))
                .child(
                    button(p, "confirm-no", no, false)
                        .on_click(cx.listener(|this, _, _, cx| this.edit_panel(cx, |p| p.confirm = None))),
                )
        });

        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(rgb(p.border))
            .when(editing.is_some(), |d| {
                d.child(danger_button(p, "panel-delete", "Delete").on_click(cx.listener(|this, _, _, cx| this.panel_delete(cx))))
            })
            .child(div().flex_1())
            .child(button(p, "panel-cancel", "Cancel", false).on_click(cx.listener(|this, _, w, cx| {
                if !this.panel.as_ref().is_some_and(|p| p.busy) {
                    this.close_panel(w, cx)
                }
            })))
            .child(portix_tour::anchor(
                "tour-save",
                button(p, "panel-save", if panel.busy { "Saving\u{2026}" } else { "Save" }, true)
                    .on_click(cx.listener(|this, _, w, cx| this.panel_save(w, cx))),
            ));

        let listing = theme_list.is_some();
        Some(
            div()
                .key_context("ProfilePanel")
                .on_action(cx.listener(|this, _: &PanelCancel, w, cx| this.panel_cancel(w, cx)))
                .w(px(PANEL_WIDTH))
                .flex_none()
                .flex()
                .flex_col()
                .bg(rgb(p.surface))
                .border_l_1()
                .border_color(rgb(p.border))
                // Choosing a theme shows only the list and its back arrow: no close or save to hit by accident.
                .when(!listing, |d| d.child(
                    div()
                        .h(px(36.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px_4()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.muted))
                        .child(div().flex_1().child(if editing.is_some() { "EDIT PROFILE" } else { "NEW PROFILE" }))
                        .child(
                            div()
                                .id("panel-close")
                                .tab_index(0)
                                .size(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.))
                                .cursor_pointer()
                                .text_sm()
                                .hover(|h| h.bg(rgb(p.surface_card)).text_color(rgb(p.text)))
                                .focus(|f| f.border_1().border_color(rgb(p.accent)))
                                .tooltip(portix_ui::tooltip("Close (Esc)".into()))
                                .child("\u{d7}")
                                .on_click(cx.listener(|this, _, w, cx| this.request_close_panel(w, cx))),
                        ),
                ))
                .when(!listing, |d| d.children(bar))
                .child(
                    div()
                        // Its own scroll position, so the list opens at the top and the form keeps its place.
                        .id(if theme_list.is_some() { "profile-theme-scroll" } else { "profile-panel-scroll" })
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .map(|d| match theme_list {
                            Some(list) => d.child(list),
                            None => d
                                .child(type_row)
                                .child(portix_tour::anchor("tour-identity", identity))
                                .child(rule())
                                .when(!is_storage, |d| {
                                    d.child(portix_tour::anchor("tour-endpoint", endpoint))
                                        .child(rule())
                                        .child(portix_tour::anchor("tour-auth", auth))
                                        .child(rule())
                                        .child(terminal)
                                        .child(rule())
                                        .child(advanced)
                                })
                                .when_some(store_where, |d, w| d.child(portix_tour::anchor("tour-endpoint", w)))
                                .when_some(store_auth, |d, a| d.child(rule()).child(portix_tour::anchor("tour-auth", a))),
                        }),
                )
                .children(panel.notice.clone().map(|n| div().px_4().py_2().text_sm().text_color(rgb(p.text)).child(n)))
                .when(!listing, |d| d.child(footer)),
        )
    }
}
