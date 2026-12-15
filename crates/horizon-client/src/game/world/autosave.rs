//! The world's save on a timer (`MinecraftServer.computeNextAutosaveInterval`,
//! `onTickRateChanged`), the players' autosaves, and the world's metadata (level.dat).
use super::*;

fn save_guests_on_autosave(
    dedicated: bool,
    integrated: bool,
    stop_in_progress: bool,
    keep_owner_files: bool,
) -> bool {
    dedicated && !stop_in_progress || integrated && !keep_owner_files
}

#[cfg(test)]
mod merge_tests {
    use super::save_guests_on_autosave;

    #[test]
    fn saves_guests_for_running_dedicated_and_healthy_integrated_servers() {
        assert!(save_guests_on_autosave(true, false, false, false));
        assert!(!save_guests_on_autosave(true, false, true, false));
        assert!(save_guests_on_autosave(false, true, false, false));
        assert!(!save_guests_on_autosave(false, true, false, true));
        assert!(!save_guests_on_autosave(false, false, false, false));
    }
}

impl Game<'_> {
    pub(super) fn admit_entity_save() -> Result<()> {
        if !horizon_client::join_seq::visibility::passes_settled() {
            return Err("entity pass is lifted".into());
        }
        Ok(())
    }

    pub(super) fn save_game(&mut self) -> Result<()> {
        self.save_game_with(true)
    }

    /// `MinecraftServer.computeNextAutosaveInterval`: three hundred seconds
    /// of ticks at the rate the server runs at now - its measured rate while
    /// a `/tick sprint` runs - never fewer than a hundred.
    pub(super) fn next_autosave_interval(&self) -> i64 {
        let rate = if self.clock.sprinting() {
            1.0e9 / (self.clock.average_nanos() + 1) as f32
        } else {
            self.clock.rate()
        };
        autosave_interval(rate)
    }

    /// `MinecraftServer.onTickRateChanged`: mods hear of it, then a rate that
    /// asks for a shorter wait than the one already running shortens it.
    pub(super) fn on_tick_rate_changed(&mut self) {
        self.native_server_tick_rate_changed();
        let interval = self.next_autosave_interval();
        if interval < self.ticks_until_autosave {
            self.ticks_until_autosave = interval;
        }
    }

    pub(super) fn finish_player_autosaves(&mut self, wait: bool) -> Result<bool> {
        let saved = self.player_autosaves.completed(wait);
        if !saved.is_empty() {
            let directory = horizon_client::lan::playerdata::directory(&self.world_root);
            for player in saved {
                self.native_player_save_to_file(player.uuid, &player.name, &directory);
            }
        }
        self.player_autosaves.writes_finished()
    }

    pub(super) fn save_game_metadata(&mut self) -> Result<()> {
        self.save_maps();
        self.save_random_sequences();
        self.save_fight();
        self.save_wandering_trader();
        self.save_portal_arrivals();
        if !self.keep_owner_files {
            self.save_stats();
            self.save_advancements();
        }
        self.save_scoreboard();
        self.save_bossbars();
        self.save_schedule();
        self.save_warden_tracker();
        self.sync_level();
        // Level::write can synchronously replace the integrated owner file.
        let _ = self.finish_player_autosaves(true);
        // A stop's player phase saved the owner before the world, or could not
        // (`save_leaving_guests`): level.dat keeps that, and no player file follows it. An
        // owner a panic displaced is unplaced, which `store_owner` skips, and `keep_owner_files`
        // keeps their files.
        let owner_saved = self
            .lan
            .as_ref()
            .and_then(|host| host.owner.as_ref())
            .is_some_and(|o| self.stop_save(o.uuid) != super::lan::StopSave::Unsaved);
        let stored_owner = if owner_saved {
            None
        } else {
            self.store_owner()
        };
        if self.keep_owner_files || owner_saved {
            // Crash teardown: `sync_level` filled the player from whatever is in place, not
            // from the owner's last consistent state.
            self.level.write_keeping_player(&self.world_root)?;
        } else {
            write_level_for_role(
                &mut self.level,
                &self.world_root,
                self.options.execution_role,
            )?;
        }
        self.drop_legacy_pack_selection();
        // PlayerEvent.SaveToFile for the owner, once level.dat is written.
        if let Some((uuid, name)) = stored_owner {
            let directory = horizon_client::lan::playerdata::directory(&self.world_root);
            self.native_player_save_to_file(uuid, &name, &directory);
        }
        // PlayerList.saveAll: every placed player saves with the server, to
        // their own file (`PlayerDataStorage.save`); the owner is also in the
        // file level.dat names, which is the one it loads from
        // (`playerdata::load_owner`). The integrated server too (vanilla's
        // `IntegratedServer` saves everyone on its autosave): its LAN guests were
        // saved only when they left, so a crash of the host took them back to
        // when they had joined. Its owner is in level.dat, written above, and a
        // crash teardown (`keep_owner_files`) leaves everyone's last good file.
        let dedicated =
            self.options.execution_role == execution_role::ExecutionRole::DedicatedServer;
        let integrated =
            self.options.execution_role == execution_role::ExecutionRole::IntegratedServer;
        let save_guests = save_guests_on_autosave(
            dedicated,
            integrated,
            self.stop_players.is_some(),
            self.keep_owner_files,
        );
        if save_guests && let Some(host) = self.lan.as_mut() {
            let owner = (!dedicated)
                .then(|| host.owner.as_ref().map(|o| o.uuid))
                .flatten();
            // The vehicle tree goes into a player's file when they leave
            // (`take_parent_vehicle`); here it stays in the chunk saves.
            use horizon_core::provenance::{Pass, Place};
            // The owner's live attachments, captured for this autosave alone as
            // `store_owner` swaps them in for the pause save: the owner's guest
            // record holds a stored map, and enqueuing it as-is would overwrite
            // the file the level save just wrote with the live values.
            let owner = host.owner.as_ref().map(|o| o.uuid);
            let live = owner.map(|_| self.player_state.attachments.clone());
            let tick = host.hub.ticks;
            let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
            let (guests, mut provenance) = host.hub.provenance_parts();
            // With provenance the files are written to the disk all at once below, and each seal
            // observed once its file is there: the same view, in the same tick.
            let mut sealed = Vec::new();
            guests.update_all(|g| {
                if g.placed && Some(g.uuid) != owner {
                    // Read-only fixture input, correlated with the real save receipt.
                    // Keep this identical on the untouched/fixed selector builds.
                    if std::env::var_os("HORIZON_DEV_ADVANCEMENT_SELECTOR_AUDIT").is_some() {
                        eprintln!(
                            "advancement selector model raw: {}",
                            serde_json::json!({"conn":g.conn,"name":g.name,
                                "uuid":horizon_protocol::crypto::uuid_string(g.uuid),
                                "game_time":self.world.game_time,
                                "progress":g.advancements.to_json(&self.adv.tree, horizon_world::DATA_VERSION)})
                        );
                    }
                    if let Some(provenance) = provenance.as_deref_mut() {
                        let mut view = provenance.census_view(&max_stack);
                        view.player(g, true, false);
                        view.saved_vehicle(g);
                        sealed.push((g.conn, view.finish()));
                    } else if let (Some(owner), Some(live)) = (owner, live.as_ref()) {
                        self.player_autosaves
                            .enqueue_live(g, &self.world_root, Some((owner, live)));
                    } else {
                        self.player_autosaves.enqueue(g, &self.world_root);
                    }
                }
            });
            if let Some(provenance) = provenance {
                let players: Vec<_> = (sealed.into_iter())
                    .filter_map(|(conn, held)| {
                        guests.iter().find(|g| g.conn == conn).map(|g| {
                            let live = match (owner, &live) {
                                (Some(owner), Some(live)) if owner == g.uuid => Some(live),
                                _ => None,
                            };
                            (g, held, live)
                        })
                    })
                    .collect();
                self.player_autosaves
                    .save_disk_sealed_live(players, &self.world_root, |player, held| {
                        provenance.census(tick, Pass::Save, Place::Player(player.uuid), &held)
                    });
            }
        }
        if save_guests && let Some(host) = self.lan.as_ref() {
            self.save_connected_guest_statistics(host, dedicated);
            for guest in host.hub.guests.iter() {
                if host
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.uuid == guest.uuid)
                    || !host.play.contains_key(&guest.conn)
                {
                    continue;
                }
                self.save_guest_advancements(host, guest);
            }
        }
        self.save_world_state();
        self.message = Some(("Saved the game".into(), Instant::now()));
        Ok(())
    }

    /// The autosave doesn't `wait` for the chunks to be on disk: every
    /// generated chunk is saved, hundreds at a time, encoded and written on
    /// the region writer meanwhile.
    pub(super) fn save_game_with(&mut self, wait: bool) -> Result<()> {
        if self.remote.is_some() {
            return Ok(());
        }
        self.admit_level_save()?;
        // `DedicatedServer.saveAllChunks` tells the management protocol's clients when a save starts and when
        // it ends without failing, for every save: the command, the autosave, the pause.
        let dedicated = self.is_dedicated_server();
        if dedicated {
            dedicated::events::record_server("saving", serde_json::json!({}));
        }
        self.save_level(wait)?;
        self.save_parked_levels(wait)?;
        self.save_game_metadata()?;
        let _ = self.finish_player_autosaves(wait);
        self.native_world_saved(wait);
        if let Some(sink) = self.lan.as_ref().and_then(|host| host.hub.provenance()) {
            sink.flush(horizon_core::provenance::Flush::Save);
        }
        if dedicated {
            dedicated::events::record_server("saved", serde_json::json!({}));
        }
        Ok(())
    }
}

impl Game<'_> {
    pub(super) fn admit_level_save(&self) -> Result<()> {
        // A carrier transfer that broke after `prepared` stopped the
        // session (`carrier_stop_session`): its recovery replays the
        // affected regions from the disk state the transfer itself
        // wrote, so no later save — the autosave a later tick would
        // run, or any exit path's — may write over them.
        if self.world.carrier_fences.is_broken() {
            return Err(
                "a carrier transfer did not finish; the world is left for recovery at reopen"
                    .into(),
            );
        }
        Self::admit_entity_save()?;
        Ok(())
    }
}
