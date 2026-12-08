#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    scheduler_app::web::serve().await?;
    Ok(())
}
