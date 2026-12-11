use std::{env, error::Error, fs::File, io::Read, process::ExitCode};

use emo_contracts::{ContractError, Contracts, Envelope, MAX_ENVELOPE_BYTES, sha256};
use prost::Message;

const CONFIG: &[u8] = include_bytes!("../../../docs/06_reference_config.json");
const EXAMPLES: &str = include_str!("../../../docs/07_example_records.jsonl");

fn read(path: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_ENVELOPE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ENVELOPE_BYTES {
        return Err(ContractError::TooLarge.into());
    }
    Ok(bytes)
}

fn smoke(contracts: &Contracts) -> Result<(), Box<dyn Error>> {
    contracts.validate_config(CONFIG)?;
    let mut count = 0;
    for (index, line) in EXAMPLES.lines().enumerate() {
        let bytes = line.as_bytes();
        let id = contracts
            .validate_example(bytes)
            .map_err(|error| format!("fixture line {}: {error}", index + 1))?;
        let envelope = Envelope {
            schema_id: id.into(),
            schema_digest: contracts.schema_digest(id)?.into(),
            payload_sha256: sha256(bytes),
            payload_utf8_json: bytes.into(),
        };
        contracts.decode_envelope(id, &envelope.encode_to_vec())?;
        count += 1;
    }
    let types = contracts.record_types().count();
    println!(
        "v2 has {types} registered record types. Reference config valid. {count} fixture envelopes verified."
    );
    Ok(())
}

fn run(args: &[String]) -> Result<(), Box<dyn Error>> {
    if let [cmd, directory] = args
        && cmd == "validate-package"
    {
        return emo_contracts::package::validate(
            std::path::Path::new(directory),
            &mut std::io::stdout().lock(),
        );
    }
    let contracts = Contracts::new()?;
    match args {
        [cmd] if cmd == "smoke" => smoke(&contracts)?,
        [cmd, path] if cmd == "config" => {
            contracts.validate_config(&read(path)?)?;
            println!("valid reference configuration");
        }
        [cmd, schema, path] if cmd == "record" => {
            contracts.validate_record(schema, &read(path)?)?;
            println!("valid {schema}");
        }
        [cmd, schema, path] if cmd == "verify" => {
            contracts.decode_envelope(schema, &read(path)?)?;
            println!("verified {schema}");
        }
        _ => {
            const USAGE: &str = "usage: emo-contracts validate-package DOCS_DIR | smoke | config FILE | record SCHEMA_ID JSON_FILE | verify EXPECTED_SCHEMA_ID ENVELOPE_FILE";
            return Err(USAGE.into());
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
