//! Persist chat timers separately from display metadata, including explicit off.

use super::{Archive, Delivery, Field, OptionalExtension, Result, catalog, params, status_rank};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisappearingTimer {
    /// Zero explicitly disables the timer; absence means not learned yet.
    pub seconds: u32,
    /// Setting timestamp in Unix seconds, or zero for an undated snapshot.
    pub updated_at: i64,
}

impl Archive {
    pub fn chat_timer(&self, chat: &str) -> Result<Option<DisappearingTimer>> {
        self.connection
            .query_row(catalog::template(Field::Timer)?, [chat], |row| {
                Ok(DisappearingTimer {
                    seconds: row.get(0)?,
                    updated_at: row.get(1)?,
                })
            })
            .optional()
    }

    /// History can arrive after a live timer change. Never roll it backwards.
    pub fn set_chat_timer(&self, chat: &str, timer: DisappearingTimer) -> Result<()> {
        self.connection.execute(
            catalog::template(Field::SetTimer)?,
            params![chat, timer.seconds, timer.updated_at],
        )?;
        Ok(())
    }

    /// Upgrade fallback for a direct chat whose timer older builds discarded.
    /// Only the latest non-forwarded received body, capped at 256 KiB. Returning
    /// no body for a large/missing source prevents reaching past it to stale data.
    pub fn latest_timer_source(&self, chat: &str) -> Result<Option<(i64, Option<Vec<u8>>)>> {
        self.connection
            .query_row(catalog::template(Field::TimerSource)?, [chat], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
    }

    /// A send cannot leave the worker until its final body is durable for retry.
    pub fn prepare_send_raw(&self, chat: &str, id: &str, raw: &[u8]) -> Result<bool> {
        Ok(self.connection.execute(
            catalog::template(Field::PendingBody)?,
            params![chat, id, raw, status_rank(Delivery::Pending)],
        )? == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timers_survive_reopening_disable_replays_and_identity_merges() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("archive.db");
        let lid = "123@lid";
        let pn = "15550001111@s.whatsapp.net";
        let enabled = DisappearingTimer {
            seconds: 86400,
            updated_at: 100,
        };
        let disabled = DisappearingTimer {
            seconds: 0,
            updated_at: 200,
        };
        {
            let archive = Archive::open(&path).unwrap();
            archive.set_chat_timer(lid, enabled).unwrap();
            archive.set_chat_timer(pn, disabled).unwrap();
            archive.put_lid("123", "15550001111").unwrap();
            assert!(archive.chat_timer(lid).unwrap().is_none());
        }
        let archive = Archive::open(&path).unwrap();
        assert_eq!(archive.chat_timer(pn).unwrap(), Some(disabled));
        archive.set_chat_timer(pn, enabled).unwrap();
        assert_eq!(archive.chat_timer(pn).unwrap(), Some(disabled));
        archive.clear().unwrap();
        assert!(archive.chat_timer(pn).unwrap().is_none());
    }
}
