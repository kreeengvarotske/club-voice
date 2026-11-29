fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    club_voice_client::headset::run_cli()
}
