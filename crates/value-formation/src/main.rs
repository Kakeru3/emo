use std::{env, process::ExitCode};
use value_formation::{AXES, UNIFORM_WEIGHTS, update_weights};

const USAGE: &str = "Usage: value-formation COUNT LAST_SIM_MS NOW_SIM_MS H0 H1 H2 H3 H4 H5 H6 H7";

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.as_slice() == ["--help"] {
        println!("{USAGE}\nSalience axis order: {}", AXES.join(", "));
        return Ok(());
    }
    if args.len() != 3 + AXES.len() {
        return Err(USAGE.to_owned());
    }
    let integer = |i: usize, label: &str| {
        args[i]
            .parse::<u64>()
            .map_err(|_| format!("{label} must be a nonnegative integer"))
    };
    let mut salience = [0.0; AXES.len()];
    for (i, input) in args[3..].iter().enumerate() {
        salience[i] = input
            .parse::<f64>()
            .map_err(|_| format!("invalid salience for {}", AXES[i]))?;
    }
    let attempt = update_weights(
        UNIFORM_WEIGHTS,
        salience,
        integer(0, "COUNT")?,
        integer(1, "LAST_SIM_MS")?,
        integer(2, "NOW_SIM_MS")?,
    )
    .map_err(|e| e.to_string())?;
    match attempt {
        Some(update) => {
            println!(
                "updated\nlambda={:?}\nstep_fraction={:?}\naxis\tbefore\ttarget\tafter",
                update.lambda, update.step_fraction
            );
            for (i, axis) in AXES.iter().enumerate() {
                println!(
                    "{axis}\t{}\t{}\t{}",
                    update.before[i], update.target[i], update.after[i]
                );
            }
        }
        None => println!("deferred"),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
