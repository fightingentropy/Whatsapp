//! Group delivery is the least advanced recipient, using the audience saved
//! when we send. A later membership change must not change that audience.

use super::Archive;
use crate::model::Delivery;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_receipts_survive_reopening_and_use_the_last_readers_time() {
        let path =
            std::env::temp_dir().join(format!("whatsapp-group-receipts-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let group = "123-456@g.us";
        {
            let archive = Archive::open(&path).unwrap();
            archive.ensure_chat(group, "Group").unwrap();
            archive
                .insert_message(&super::super::tests::message(group, "m", 100, true), None)
                .unwrap();
            archive.set_status(group, "m", Delivery::Sent, 100).unwrap();
            archive
                .snapshot_group_recipients(group, "m", &["a@lid".into(), "b@lid".into()])
                .unwrap();
            assert!(
                !archive
                    .group_receipt(group, "m", "a@lid", Delivery::Read, 150)
                    .unwrap()
            );
        }
        let archive = Archive::open(&path).unwrap();
        assert!(
            archive
                .group_receipt(group, "m", "b@lid", Delivery::Delivered, 130)
                .unwrap()
        );
        let row = archive.message(group, "m").unwrap().unwrap();
        assert_eq!(row.status, Delivery::Delivered);
        assert_eq!(row.delivered_at, Some(150));
        assert_eq!(row.read_at, None);
        assert!(
            archive
                .group_receipt(group, "m", "b@lid", Delivery::Read, 170)
                .unwrap()
        );
        let row = archive.message(group, "m").unwrap().unwrap();
        assert_eq!(row.status, Delivery::Read);
        assert_eq!(row.read_at, Some(170));
        assert!(
            !archive
                .group_receipt(group, "m", "a@lid", Delivery::Played, 180)
                .unwrap()
        );
        assert!(
            archive
                .group_receipt(group, "m", "b@lid", Delivery::Played, 190)
                .unwrap()
        );
        archive.delete_message(group, "m").unwrap();
        assert_eq!(
            archive
                .connection
                .query_row("SELECT COUNT(*) FROM group_receipts", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        drop(archive);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn unknown_group_audience_cannot_prove_everyone_has_read() {
        let archive = Archive::in_memory().unwrap();
        let group = "123-456@g.us";
        archive.ensure_chat(group, "Group").unwrap();
        archive
            .insert_message(
                &super::super::tests::message(group, "unknown", 50, true),
                None,
            )
            .unwrap();
        assert!(
            !archive
                .group_receipt("123-456@g.us", "unknown", "a@lid", Delivery::Read, 100)
                .unwrap()
        );
        archive.clear().unwrap();
        assert_eq!(
            archive
                .connection
                .query_row("SELECT COUNT(*) FROM group_receipts", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
