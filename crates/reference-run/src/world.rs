//! The fixture world owns its energy register and immutable receipts in a
//! separate transaction from the Core. Recovery only reads these facts.
use crate::{
    Result,
    model::{Intent, Observation, Receipt},
};
use persistence::Scope;
use postgres::{Client, NoTls};

pub struct World(Client);
impl World {
    pub fn connect(url: &str) -> Result<Self> {
        let mut c = Client::connect(url, NoTls)?;
        c.batch_execute("SET synchronous_commit TO on")?;
        Ok(Self(c))
    }
    // The coordinator holds the branch writer guard. Keep initialization and
    // the immutable enrollment compatible across separately committed facts.
    pub fn begin_genesis(
        &mut self,
        scope: Scope,
        initial_energy: i32,
        existing_allowed: bool,
    ) -> Result<postgres::Transaction<'_>> {
        let mut tx = self.0.transaction()?;
        tx.query_one("SELECT pg_advisory_xact_lock(7104383441792391)", &[])?;
        tx.batch_execute("CREATE SCHEMA IF NOT EXISTS emo_reference_world;
            CREATE TABLE IF NOT EXISTS emo_reference_world.registers(
                agent text NOT NULL,branch text NOT NULL,sequence bigint NOT NULL CHECK(sequence>=0),
                energy integer NOT NULL CHECK(energy BETWEEN 0 AND 1000),PRIMARY KEY(agent,branch));
            CREATE TABLE IF NOT EXISTS emo_reference_world.receipts(
                agent text NOT NULL,branch text NOT NULL,action_id text NOT NULL,sequence bigint NOT NULL,
                evidence bytea NOT NULL, digest bytea GENERATED ALWAYS AS (sha256(evidence)) STORED,
                PRIMARY KEY(agent,branch,action_id),UNIQUE(agent,branch,sequence),
                FOREIGN KEY(agent,branch) REFERENCES emo_reference_world.registers);
            DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_trigger WHERE tgrelid='emo_reference_world.receipts'::regclass AND tgname='immutable_fact') THEN
                CREATE TRIGGER immutable_fact BEFORE UPDATE OR DELETE ON emo_reference_world.receipts FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();
            END IF; END $$;")?;
        let created = tx.execute(
            "INSERT INTO emo_reference_world.registers VALUES($1,$2,0,$3) ON CONFLICT DO NOTHING",
            &[&scope.agent_id, &scope.branch_id, &initial_energy],
        )?;
        if created == 0 && !existing_allowed {
            return Err("existing fixture register without research enrollment; retry its original initializer".into());
        }
        let row = tx.query_one(
            "SELECT sequence,energy FROM emo_reference_world.registers
                WHERE agent=$1 AND branch=$2 FOR UPDATE",
            &[&scope.agent_id, &scope.branch_id],
        )?;
        if row.get::<_, i64>(0) != 0 || row.get::<_, i32>(1) != initial_energy {
            return Err("fixture register differs from original genesis condition".into());
        }
        Ok(tx)
    }
    pub fn observe(&mut self, s: Scope) -> Result<Observation> {
        let row=self.0.query_one("SELECT sequence,energy FROM emo_reference_world.registers WHERE agent=$1 AND branch=$2",&[&s.agent_id,&s.branch_id])?;
        Ok(Observation {
            sequence: row.get(0),
            energy: row.get(1),
        })
    }
    pub fn receipt(&mut self, s: Scope, id: &str) -> Result<Option<Vec<u8>>> {
        let row=self.0.query_opt("SELECT evidence,digest FROM emo_reference_world.receipts WHERE agent=$1 AND branch=$2 AND action_id=$3",&[&s.agent_id,&s.branch_id,&id])?;
        row.map(|r| {
            let bytes: Vec<u8> = r.get(0);
            if r.get::<_, &[u8]>(1) != persistence::digest(&bytes) {
                return Err("world receipt hash mismatch".into());
            }
            Ok(bytes)
        })
        .transpose()
    }
    pub fn apply_claimed(&mut self, s: Scope, claimed: &[u8]) -> Result<()> {
        let intent: Intent = serde_json::from_slice(claimed)?;
        if intent.agent != s.agent_id || intent.branch != s.branch_id {
            return Err("claimed action scope mismatch".into());
        }
        let delta: i32 = match intent.selected.as_str() {
            "recover" => 1,
            "avoid-loss" => -1,
            _ => return Err("unknown fixture action".into()),
        };
        let mut tx = self.0.transaction()?;
        let observed = tx
            .query_opt(
                "UPDATE emo_reference_world.registers SET sequence=sequence+1,energy=energy+$5
            WHERE agent=$1 AND branch=$2 AND sequence=$3 AND energy=$4 RETURNING sequence,energy",
                &[
                    &s.agent_id,
                    &s.branch_id,
                    &intent.observation.sequence,
                    &intent.observation.energy,
                    &delta,
                ],
            )?
            .ok_or("world precondition changed; action remains unresolved")?;
        let receipt = Receipt {
            intent: intent.clone(),
            intent_sha256: crate::model::hash(claimed),
            after: Observation {
                sequence: observed.get(0),
                energy: observed.get(1),
            },
        };
        let evidence = serde_json::to_vec(&receipt)?;
        tx.execute("INSERT INTO emo_reference_world.receipts (agent,branch,action_id,sequence,evidence) VALUES($1,$2,$3,$4,$5)",
            &[&s.agent_id,&s.branch_id,&intent.message_id,&receipt.after.sequence,&evidence])?;
        tx.commit()?;
        Ok(())
    }
}
