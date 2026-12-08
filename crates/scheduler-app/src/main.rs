use scheduler_app::{RunResult, Simulation, SimulationOptions, StopReason};
use scheduler_core::parse_configuration;
use serde::Serialize;
use std::{error::Error, fs::File, io::BufWriter};

fn main() {
    if let Err(error) = execute() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn execute() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 5 {
        return Err("Usage: scheduler-app CONFIG.json MODE COUNT OUTPUT.json; MODE: ticks | until | step (COUNT=1)".into());
    }
    let configuration = parse_configuration(&std::fs::read_to_string(&args[1])?)?;
    let count: u64 = args[3].parse()?;
    let mut simulation = Simulation::new(configuration, SimulationOptions::default(), "headless-run".into())?;
    let result = match args[2].as_str() {
        "ticks" => simulation.run_ticks(count),
        "until" => simulation.run_until_stopped(count),
        "step" if count == 1 => simulation.step().map(|()| RunResult {
            reason: StopReason::RequestedTicks, report: simulation.report(),
        }),
        _ => return Err("Mode must be ticks, until, or step (count must be 1 for step)".into()),
    };
    match result {
        Ok(result) => {
            write_json(&args[4], &result)?;
            println!("{:?}; {:?}; time={} ms; completed={}/{}; report={}", result.reason,
                result.report.status, result.report.metrics.elapsed_ms, result.report.metrics.completed_pieces,
                result.report.metrics.inventory, args[4]);
        }
        Err(error) => {
            // Preserve the state/claims at failure; never force cleanup to make a report look successful.
            write_json(&args[4], &RunResult { reason: StopReason::Failed, report: simulation.report() })?;
            return Err(Box::new(error));
        }
    }
    Ok(())
}

fn write_json(path: &str, value: &impl Serialize) -> Result<(), Box<dyn Error>> {
    let mut output = BufWriter::new(File::create(path)?);
    serde_json::to_writer_pretty(&mut output, value)?;
    use std::io::Write;
    output.flush()?;
    Ok(())
}
