use fanfare::step_async;

use super::{CARGO, COMPILER, Error, Result, Service, State, upload, work};

pub async fn deploy(service: Service) -> Result {
    if service.state == State::Frozen {
        fanfare::skip_task("frozen until Monday");
        return Ok(());
    }

    step_async("building", build(&service)).await?;
    step_async("uploading", upload()).await?;
    step_async("restarting", work(500)).await?;

    let revision = service.revision;
    fanfare::result(format!("revision {revision}"));
    Ok(())
}

async fn build(service: &Service) -> Result {
    for n in 0..service.crates {
        fanfare::progress(n, service.crates);
        work(60).await?;
    }

    if service.state == State::Broken {
        fanfare::output(COMPILER);
        return Err(Error::building(service.name));
    }

    fanfare::output(CARGO);
    Ok(())
}
