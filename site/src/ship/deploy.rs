use fanfare::Scope;

use super::{CARGO, COMPILER, Error, Result, Service, State, restart, upload, work};

pub async fn deploy(scope: Scope, service: Service) -> Result {
    if service.state == State::Frozen {
        scope.skip_task("frozen until Monday");
        return Ok(());
    }

    scope
        .step("building")
        .run_async(|scope| build(scope, &service))
        .await?;
    scope.step("uploading").run_async(upload).await?;
    scope.step("restarting").run_async(restart).await?;

    let revision = service.revision;
    scope.result(format!("revision {revision}"));
    Ok(())
}

async fn build(scope: Scope, service: &Service) -> Result {
    for n in 0..service.crates {
        scope.progress(n, service.crates);
        work(&scope, 60).await?;
    }

    if service.state == State::Broken {
        scope.output(COMPILER);
        return Err(Error::building(service.name));
    }

    scope.output(CARGO);
    Ok(())
}
