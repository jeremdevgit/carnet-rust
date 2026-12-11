// SPDX-License-Identifier: GPL-3.0-or-later — Copyright (C) 2026 jeremdevgit
//! Interface des mises à jour : bandeau, réglage et bouton « Rechercher maintenant ».

use super::App;
use carnet_rust::i18n::tr;
use carnet_rust::update::Status;
use eframe::egui;
use std::time::{Duration, Instant};

fn error_text(detail: &str, lang: usize) -> String {
    if detail.starts_with("network") {
        tr(
            "Impossible de rechercher les mises à jour. Vérifiez votre connexion.",
            lang,
        )
        .to_string()
    } else {
        tr("La mise à jour a échoué : {detail}", lang).replace("{detail}", detail)
    }
}

impl App {
    /// Recherche automatique 10 s après le lancement puis toutes les 24 h.
    pub(super) fn update_tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.update_schedule.due(now, self.update_auto) && !self.updater.busy() {
            self.updater.check(false);
        }
        let wait = self.update_schedule.wait(now);
        ctx.request_repaint_after(wait.max(Duration::from_secs(1)));
        if matches!(self.updater.status(), Status::Ready) {
            // l'installateur est lancé : il remplace l'application puis la relance
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Bandeau « Version X disponible » + nouveautés + Installer / Plus tard.
    pub(super) fn update_banner(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        if let Some(v) = self.failed_update.clone() {
            egui::Panel::top("update_failed")
                .frame(super::glass_frame(self.dark).inner_margin(10))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            egui::Color32::from_rgb(235, 170, 80),
                            tr(
                                "La mise à jour vers la version {v} n'a pas abouti. Vous utilisez toujours la version précédente.",
                                lang,
                            )
                            .replace("{v}", &v.to_string()),
                        );
                        if ui.button("OK").clicked() {
                            self.failed_update = None;
                        }
                    });
                });
        }
        let status = self.updater.status();
        let progress = match &status {
            Status::Downloading { done, total } => Some(
                tr("Téléchargement… {pct} %", lang)
                    .replace("{pct}", &(done * 100 / (*total).max(1)).to_string()),
            ),
            Status::Verifying => Some(tr("Vérification de la signature…", lang).to_string()),
            Status::Installing | Status::Ready => {
                Some(tr("Installation… l'application va redémarrer.", lang).to_string())
            }
            _ => None,
        };
        let failed = match &status {
            Status::Failed(d) if self.install_attempted => Some(error_text(d, lang)),
            _ => None,
        };
        let offer = self.updater.visible_offer();
        if progress.is_none() && failed.is_none() && offer.is_none() {
            return;
        }
        egui::Panel::top("update_banner")
            .frame(super::glass_frame(self.dark).inner_margin(10))
            .show(ui, |ui| {
                if let Some(text) = progress {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text);
                    });
                    return;
                }
                if let Some(text) = failed {
                    ui.colored_label(egui::Color32::from_rgb(235, 110, 100), text);
                }
                let Some(offer) = offer else { return };
                ui.horizontal_wrapped(|ui| {
                    ui.strong(
                        tr("Version {v} disponible", lang).replace("{v}", &offer.version.to_string()),
                    );
                    if offer.files.is_some() {
                        // le brouillon est enregistré avant que l'installateur ferme l'application
                        if ui.button(tr("Installer", lang)).clicked() && self.save_draft() {
                            self.install_attempted = true;
                            let _ = self.updater.install();
                        }
                    } else {
                        ui.hyperlink_to(tr("Voir la version sur GitHub", lang), &offer.page);
                    }
                    if ui.button(tr("Plus tard", lang)).clicked() {
                        self.updater.dismiss();
                    }
                });
                if offer.files.is_none() {
                    ui.label(tr(
                        "Cette installation ne peut pas être mise à jour automatiquement. Téléchargez la nouvelle version.",
                        lang,
                    ));
                }
                if !offer.notes.is_empty() {
                    egui::CollapsingHeader::new(tr("Nouveautés", lang))
                        .id_salt("update_notes")
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                                // texte brut : jamais interprété
                                ui.add(egui::Label::new(offer.notes.as_str()).wrap());
                            });
                        });
                }
            });
    }

    /// Réglage dans la fenêtre « Paramètres ».
    pub(super) fn update_settings(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        ui.separator();
        if ui
            .checkbox(
                &mut self.update_auto,
                tr("Rechercher les mises à jour automatiquement", lang),
            )
            .changed()
            && let Err(e) = self.store.set_setting(
                "auto_update",
                if self.update_auto { "true" } else { "false" },
            )
        {
            self.fail(e);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.updater.busy(),
                    egui::Button::new(tr("Rechercher maintenant", lang)),
                )
                .clicked()
            {
                self.updater.check(true);
            }
            let text = match self.updater.status() {
                Status::Checking => Some(tr("Recherche en cours…", lang).to_string()),
                Status::UpToDate => Some(tr("Vous avez la dernière version.", lang).to_string()),
                Status::Failed(d) => Some(error_text(&d, lang)),
                _ => None,
            };
            if let Some(text) = text {
                ui.label(text);
            }
        });
        ui.small(tr(
            "Pour chercher les mises à jour, l'application contacte uniquement GitHub (github.com). Aucune donnée personnelle n'est envoyée.",
            lang,
        ));
    }
}
