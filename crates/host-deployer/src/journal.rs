//! Single writer, with a durable intent before any external effect. No I/O inside SQLite TX.
use crate::{
    Fault,
    protocol::{Action, HostDeployCommandV1},
};
use erp_sdk_core::jcs_sha256_hex;
use std::path::Path;
use aifina_store_sqlite::rusqlite::{Connection, OptionalExtension, params};

pub(crate) struct Journal {
    db: Connection,
    _lock: std::fs::File,
}

pub(crate) enum Claim {
    Done(String),
    Execute { replay: bool },
}

impl Journal {
    pub(crate) fn open(path: &Path) -> crate::Result<Self> {
        let lock = std::fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        lock.try_lock()?;
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS orders(
             origin_order_line_id TEXT PRIMARY KEY, order_hash TEXT NOT NULL, instance_id TEXT UNIQUE,
             org_id TEXT UNIQUE, fqdn TEXT UNIQUE, state TEXT NOT NULL) STRICT;
            CREATE TABLE IF NOT EXISTS operations(
             operation_id TEXT PRIMARY KEY,payload_sha256 TEXT NOT NULL,origin_order_line_id TEXT NOT NULL,
             target TEXT NOT NULL,state TEXT NOT NULL) STRICT;
            CREATE UNIQUE INDEX IF NOT EXISTS step_owner ON operations(origin_order_line_id,target)
             WHERE target <> 'INSTANCE_RESERVED';")?;
        Ok(Self { db, _lock: lock })
    }

    pub(crate) fn claim(
        &mut self,
        c: &HostDeployCommandV1,
        digest: &str,
        allowed: bool,
    ) -> Result<Claim, Fault> {
        let tx = self.db.transaction()?;
        let (before, target) = c.action.transition();
        let o = &c.order;
        let line = &o.origin_order_line_id;
        let prior = tx
            .query_row(
                "SELECT payload_sha256,state FROM operations WHERE operation_id=?",
                [&c.operation_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        if let Some((hash, state)) = &prior {
            if hash != digest {
                return Err(Fault::Conflict);
            }
            if state != "PENDING" {
                return Ok(Claim::Done(state.to_owned()));
            }
        }
        if !allowed {
            return Err(Fault::Denied);
        }
        let hash = jcs_sha256_hex(o)?;
        if c.action == Action::ReserveInstance {
            tx.execute(
                "INSERT OR IGNORE INTO orders VALUES(?,?,?,?,?,'PAYMENT_CONFIRMED')",
                params![
                    line,
                    hash,
                    o.instance_id,
                    o.org_id,
                    format!("{}.{}", o.slug, o.release.base_domain)
                ],
            )?;
        }
        let (stored, state) = tx
            .query_row(
                "SELECT order_hash,state FROM orders WHERE origin_order_line_id=?",
                [line],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
            .ok_or(Fault::Sequence)?;
        if stored != hash {
            return Err(Fault::Conflict);
        }
        // A redelivered payment may carry a fresh transport ID. Bind it too.
        if c.action == Action::ReserveInstance && state != before {
            tx.execute(
                "INSERT INTO operations VALUES(?,?,?,?,?)",
                params![c.operation_id, digest, line, target, target],
            )?;
            tx.commit()?;
            return Ok(Claim::Done(target.into()));
        }
        if state != before {
            return Err(Fault::Sequence);
        }
        if prior.is_none()
            && tx.execute(
                "INSERT OR IGNORE INTO operations VALUES(?,?,?,?,'PENDING')",
                params![c.operation_id, digest, line, target],
            )? != 1
        {
            return Err(Fault::Sequence);
        }
        tx.commit()?;
        Ok(Claim::Execute {
            replay: prior.is_some(),
        })
    }

    pub(crate) fn finish(&mut self, c: &HostDeployCommandV1) -> Result<&'static str, Fault> {
        let tx = self.db.transaction()?;
        let (before, target) = c.action.transition();
        let line = &c.order.origin_order_line_id;
        if tx.execute(
            "UPDATE orders SET state=? WHERE origin_order_line_id=? AND state=?",
            params![target, line, before],
        )? != 1
        {
            return Err(Fault::Sequence);
        }
        let state = if c.action == Action::PublishRoute {
            tx.execute("UPDATE orders SET state='READY' WHERE origin_order_line_id=? AND state='ROUTE_READY'",[line])?;
            "READY"
        } else {
            target
        };
        tx.execute(
            "UPDATE operations SET state=? WHERE operation_id=?",
            params![state, c.operation_id],
        )?;
        tx.commit()?;
        Ok(state)
    }
}
