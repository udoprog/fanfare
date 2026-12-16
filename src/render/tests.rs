use super::*;
use crate::model::{Ids, Span};
use crate::output::{List, Printed};
use crate::settings::Accent;
use crate::terminal::clean_output;

/// What fits on a terminal with 80 columns and 24 rows.
const ROOM: Size = Size {
    columns: 79,
    rows: 23,
};

const COMPILER: &str = "\
error[E0432]: unresolved import `crate::queue::Retry`
 --> api/src/jobs.rs:4:5
  |
4 | use crate::queue::Retry;
  |     ^^^^^^^^^^^^^^^^^^^ no `Retry` in `queue`

error: could not compile `api` (lib) due to 1 previous error
";

/// A run where time only passes when told to.
struct Run {
    renderer: Renderer,
    ids: Ids,
    now: Duration,
    kept: Vec<String>,
}

impl Run {
    fn new(live: bool, verbosity: Verbosity) -> Self {
        let options = Options {
            name: String::from("ship"),
            crates: vec![String::from("ship"), String::from("ship-image")],
            live,
            verbosity,
        };

        Self {
            renderer: Renderer::new(options),
            ids: Ids::default(),
            now: Duration::ZERO,
            kept: Vec::new(),
        }
    }

    fn live() -> Self {
        Self::new(true, Verbosity::Normal)
    }

    fn plain() -> Self {
        Self::new(false, Verbosity::Normal)
    }

    /// Set the time in milliseconds.
    fn at(&mut self, millis: u64) {
        self.now = Duration::from_millis(millis);
    }

    fn keep(&mut self, lines: Vec<Kept>) {
        self.kept.extend(lines.iter().map(|line| match line {
            Kept::Line(line) => line.render(None),
            Kept::Output(output) => clean_output(output, false),
        }));
    }

    fn apply(&mut self, change: Change) {
        let lines = self.renderer.apply(change, self.now);
        self.keep(lines);
    }

    fn group(&mut self, name: &str, total: impl Into<Option<u64>>) -> GroupId {
        let id = self.ids.group();

        self.start_group(id, None, name, total.into());
        id
    }

    /// Start a group in a task or step.
    fn group_in(&mut self, parent: NodeId, name: &str, total: impl Into<Option<u64>>) -> GroupId {
        let id = self.ids.group();
        self.start_group(id, Some(parent), name, total.into());
        id
    }

    fn start_group(&mut self, id: GroupId, parent: Option<NodeId>, name: &str, total: Option<u64>) {
        self.apply(Change::GroupStarted {
            id,
            parent,
            name: name.to_owned(),
            total,
        });
    }

    fn task(&mut self, group: GroupId, name: &str) -> NodeId {
        let id = self.ids.node();
        let name = name.to_owned();
        self.apply(Change::TaskStarted { id, group, name });
        id
    }

    fn step(&mut self, parent: NodeId, name: &str) -> NodeId {
        let id = self.ids.node();
        let name = name.to_owned();
        self.apply(Change::StepStarted { id, parent, name });
        id
    }

    fn tell(&mut self, node: impl Into<Option<NodeId>>, feedback: Feedback) {
        let node = node.into();
        self.apply(Change::Feedback { node, feedback });
    }

    fn activity(&mut self, node: NodeId, activity: &str) {
        self.tell(node, Feedback::Activity(activity.to_owned()));
    }

    fn items(&mut self, node: NodeId, done: u64, total: impl Into<Option<u64>>) {
        self.progress(node, Unit::Items, done, total.into());
    }

    fn bytes(&mut self, node: NodeId, done: u64, total: impl Into<Option<u64>>) {
        self.progress(node, Unit::Bytes, done, total.into());
    }

    fn progress(&mut self, node: NodeId, unit: Unit, done: u64, total: Option<u64>) {
        self.tell(node, Feedback::Progress(Progress { unit, done, total }));
    }

    fn output(&mut self, node: impl Into<Option<NodeId>>, output: &str) {
        self.tell(node, Feedback::Output(output.as_bytes().to_vec()));
    }

    fn hint(&mut self, node: impl Into<Option<NodeId>>, hint: &str) {
        self.tell(node, Feedback::Hint(hint.to_owned()));
    }

    fn found(&mut self, node: impl Into<Option<NodeId>>, diagnostic: Diagnostic) {
        let node = node.into();
        self.apply(Change::Diagnostic { node, diagnostic });
    }

    fn end(&mut self, id: NodeId, outcome: Outcome) {
        self.apply(Change::Ended {
            id,
            outcome,
            took: None,
        });
    }

    fn ok(&mut self, id: NodeId, result: &str) {
        if !result.is_empty() {
            self.tell(id, Feedback::Result(result.to_owned()));
        }

        self.end(id, Outcome::Ok);
    }

    fn skip(&mut self, id: NodeId, reason: &str) {
        let reason = reason.to_owned();
        self.end(id, Outcome::Skipped { reason });
    }

    fn fail(&mut self, id: NodeId, failure: &Failure) {
        self.end(id, Outcome::Failed(Some(failure.clone())));
    }

    fn program(
        &mut self,
        node: impl Into<Option<NodeId>>,
        command: &[&str],
        importance: Importance,
    ) -> ProgramId {
        self.program_on(node, command, None, importance)
    }

    fn program_on(
        &mut self,
        node: impl Into<Option<NodeId>>,
        command: &[&str],
        host: Option<&str>,
        importance: Importance,
    ) -> ProgramId {
        let id = self.ids.program();
        let (program, args) = command.split_first().unwrap();

        let invocation = Invocation {
            program: (*program).to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            host: host.map(str::to_owned),
            importance,
        };

        let node = node.into();
        self.apply(Change::ProgramStarted {
            id,
            node,
            invocation,
        });
        id
    }

    fn printed(&mut self, id: ProgramId, output: &str) {
        let output = output.as_bytes().to_vec();
        self.apply(Change::ProgramOutput { id, output });
    }

    fn exit(&mut self, id: ProgramId, exit: impl Into<Option<Exit>>) {
        let exit = exit.into();
        self.apply(Change::ProgramEnded { id, exit });
    }

    fn end_group(&mut self, id: GroupId) {
        self.apply(Change::GroupEnded { id });
        let last = self.renderer.take_last();
        self.keep(last);
    }

    /// What was left behind since the last time.
    #[track_caller]
    fn assert_kept(&mut self, expected: &str) {
        assert_lines(&std::mem::take(&mut self.kept), expected);
    }

    #[track_caller]
    fn assert_drawn(&self, size: Size, expected: &str) {
        let lines = self.renderer.draw(size, self.now);
        let columns = usize::from(size.columns);
        assert!(lines.iter().all(|line| line.width() <= columns));
        assert!(lines.len() <= usize::from(size.rows));
        let lines = lines.iter().map(|line| line.render(None));
        assert_lines(&lines.collect::<Vec<_>>(), expected);
    }
}

#[track_caller]
fn assert_lines(lines: &[String], expected: &str) {
    let expected = expected.strip_prefix('\n').unwrap_or(expected);
    let mut actual = lines.join("\n");

    if !lines.is_empty() {
        actual.push('\n');
    }

    assert!(
        actual == expected,
        "expected:\n{expected}\nactual:\n{actual}"
    );
}

fn failure(messages: &[&str], hints: &[&str]) -> Failure {
    let mut messages = messages.iter().map(|m| (*m).to_owned());

    Failure {
        message: messages.next().unwrap(),
        causes: messages.collect(),
        hints: hints.iter().map(|h| (*h).to_owned()).collect(),
    }
}

fn cannot_compile() -> Failure {
    failure(
        &[
            "cannot compile `api`",
            "`cargo build --release` exited with 101",
        ],
        &["run `ship build api` to build it without deploying"],
    )
}

fn event(level: Level, target: &str, message: &str, fields: &[(&str, &str)]) -> LogEvent {
    LogEvent {
        level,
        target: target.to_owned(),
        message: message.to_owned(),
        fields: fields.iter().map(field).collect(),
        spans: Vec::new(),
    }
}

fn field((name, value): &(&str, &str)) -> Field {
    Field {
        name: (*name).to_owned(),
        value: (*value).to_owned(),
    }
}

#[test]
fn one_task_live() {
    let mut run = Run::live();
    run.at(200);
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    let reading = run.step(web, "reading manifests");
    run.at(1600);
    run.ok(reading, "3 changed");
    let building = run.step(web, "building");
    let compiling = run.step(building, "compiling");
    run.items(compiling, 148, 214);
    run.activity(compiling, "serde_derive");
    run.at(23_200);

    run.assert_kept(
        "
✓   1.4s reading manifests · 3 changed
",
    );

    run.assert_drawn(
        ROOM,
        "
▸  21.6s building › compiling 148/214 · serde_derive
⠹  23.0s ship deploy web
",
    );
}

#[test]
fn one_task_with_steps_next_to_each_other() {
    let mut run = Run::live();
    run.at(800);
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    run.at(40_200);
    let uploading = run.step(web, "uploading");
    let image = run.step(uploading, "image");
    let assets = run.step(uploading, "assets");
    run.bytes(image, 31_500_000, 48_200_000);
    run.items(assets, 212, 340);
    run.activity(assets, "fonts/inter-var.woff2");
    run.at(45_400);

    run.assert_drawn(
        ROOM,
        "
▸   5.2s uploading › image 31.5 MB/48.2 MB
▸   5.2s uploading › assets 212/340 · fonts/inter-var.woff2
⠼  44.6s ship deploy web
",
    );
}

#[test]
fn what_is_cleared_leaves_the_live_line() {
    let mut run = Run::live();
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    let installing = run.step(web, "installing");
    run.bytes(installing, 500, 1000);
    run.activity(installing, "tools.tar.gz");

    run.tell(installing, Feedback::ClearProgress);

    run.assert_drawn(
        ROOM,
        "
▸   0.0s installing · tools.tar.gz
⠋   0.0s ship deploy web
",
    );

    run.items(installing, 1, 2);
    run.tell(installing, Feedback::ClearActivity);

    run.assert_drawn(
        ROOM,
        "
▸   0.0s installing 1/2
⠋   0.0s ship deploy web
",
    );
}

#[test]
fn clearing_prints_nothing_when_plain() {
    let mut run = Run::plain();
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    run.activity(web, "tools.tar.gz");
    run.items(web, 1, 2);
    run.tell(web, Feedback::ClearActivity);
    run.tell(web, Feedback::ClearProgress);
    run.assert_kept("");
}

/// The whole first scene, which is the same live except for the reminder.
fn deploy_web(mut run: Run) -> Run {
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    let reading = run.step(web, "reading manifests");
    run.at(1400);
    run.ok(reading, "3 changed");
    let building = run.step(web, "building");
    let compiling = run.step(building, "compiling");
    run.activity(compiling, "tokio");
    run.items(compiling, 189, 214);

    for at in [31_300, 31_400, 32_000] {
        run.at(at);
        let lines = run.renderer.remind(run.now);
        run.keep(lines);
    }

    run.at(35_300);
    run.ok(compiling, "214 crates");
    let packing = run.step(building, "packing");
    run.at(39_400);
    run.ok(packing, "48.2 MB");
    run.ok(building, "");
    let uploading = run.step(web, "uploading");
    let image = run.step(uploading, "image");
    let assets = run.step(uploading, "assets");
    run.at(45_200);
    run.ok(assets, "340 files");
    run.at(47_300);
    run.ok(image, "48.2 MB");
    run.ok(uploading, "");
    let checking = run.step(web, "checking");
    run.ok(checking, "");
    let switching = run.step(web, "switching traffic");
    run.at(50_600);
    run.ok(switching, "revision 42");
    run.ok(web, "https://web.example.com");
    run.end_group(group);
    run
}

#[test]
fn one_task_plain() {
    deploy_web(Run::plain()).assert_kept(
        "
✓   1.4s reading manifests · 3 changed
▸  30.0s building › compiling 189/214
✓  33.9s building › compiling · 214 crates
✓   4.1s building › packing · 48.2 MB
✓  38.0s building
✓   5.8s uploading › assets · 340 files
✓   7.9s uploading › image · 48.2 MB
✓   7.9s uploading
✓   3.3s switching traffic · revision 42
✓  50.6s ship deploy web · https://web.example.com
",
    );
}

#[test]
fn live_leaves_the_same_lines() {
    let mut plain = deploy_web(Run::plain()).kept;
    plain.retain(|line| !line.starts_with('▸'));
    assert_eq!(deploy_web(Run::live()).kept, plain);
}

#[test]
fn quiet_is_only_about_what_is_wrong() {
    deploy_web(Run::new(false, Verbosity::Quiet)).assert_kept("");

    let mut run = Run::new(false, Verbosity::Quiet);
    let group = run.group("deploy", 2);
    let web = run.task(group, "web");
    let api = run.task(group, "api");
    run.ok(web, "");
    run.end(api, Outcome::Failed(None));
    run.end_group(group);

    run.assert_kept(
        "
✗   0.0s api deploy 2/2 · failed
✗  error api failed
✗   0.0s ship deploy · 1 ok · 1 failed
",
    );
}

#[test]
fn verbose_leaves_every_step() {
    let mut run = Run::new(true, Verbosity::Verbose);
    let group = run.group("deploy", 2);
    let web = run.task(group, "web");
    let step = run.step(web, "checking");
    run.ok(step, "");
    run.assert_kept("✓   0.0s web checking\n");
}

const SERVICES: [&str; 14] = [
    "ledger", "status", "admin", "auth", "api", "billing", "web", "worker", "search", "mailer",
    "gateway", "cron", "docs", "proxy",
];

/// 14 services, of which 4 are done and 10 are running.
fn deploy_many(mut run: Run) -> Run {
    run.at(300);
    let group = run.group("deploy", 14);
    let tasks = SERVICES.map(|name| run.task(group, name));
    let [
        ledger,
        status,
        admin,
        auth,
        api,
        billing,
        web,
        worker,
        search,
        mailer,
        gateway,
        cron,
        docs,
        proxy,
    ] = tasks;

    run.skip(ledger, "frozen until 2027-01-04");
    let reading = run.step(status, "reading manifests");
    run.at(1200);
    run.ok(reading, "1 changed");
    run.at(1400);

    let compile = |run: &mut Run, task, done, total, activity: &str| {
        let building = run.step(task, "building");
        let compiling = run.step(building, "compiling");
        run.items(compiling, done, total);
        run.activity(compiling, activity);
    };

    compile(&mut run, api, 148, 214, "serde_derive");
    run.at(1600);
    compile(&mut run, billing, 61, 187, "ring");
    run.at(18_700);
    run.ok(status, "revision 8");
    run.at(20_700);
    let building = run.step(search, "building");
    run.step(building, "packing");
    run.at(23_200);
    run.ok(admin, "revision 31");
    run.at(23_600);
    compile(&mut run, mailer, 33, 96, "lettre");
    run.at(26_800);
    let uploading = run.step(web, "uploading");
    let image = run.step(uploading, "image");
    run.bytes(image, 31_500_000, 48_200_000);
    run.at(29_500);
    let switching = run.step(worker, "switching traffic");
    run.activity(switching, "waiting for 2 of 3 replicas");
    run.at(30_700);

    for task in [gateway, cron, docs, proxy] {
        run.step(task, "reading manifests");
    }

    run.at(31_300);
    run.ok(auth, "revision 19");
    run.at(31_700);
    run
}

#[test]
fn many_tasks_live() {
    let mut run = deploy_many(Run::live());

    run.assert_kept(
        "
○        ledger  deploy 1/14 · skipped: frozen until 2027-01-04
✓  18.4s status  deploy 2/14 · revision 8
✓  22.9s admin   deploy 3/14 · revision 31
✓  31.0s auth    deploy 4/14 · revision 19
",
    );

    run.assert_drawn(
        ROOM,
        "
▸  30.3s api     building › compiling 148/214 · serde_derive
▸  30.1s billing building › compiling 61/187 · ring
▸   4.9s web     uploading › image 31.5 MB/48.2 MB
▸   2.2s worker  switching traffic · waiting for 2 of 3 replicas
▸  11.0s search  building › packing
▸   8.1s mailer  building › compiling 33/96 · lettre
▸   1.0s gateway reading manifests
         … and 3 more
⠧  31.4s ship deploy ━━━━━─────────────── 4/14
",
    );
}

#[test]
fn many_tasks_plain() {
    let mut run = deploy_many(Run::plain());

    run.assert_kept(
        "
○        ledger  deploy 1/14 · skipped: frozen until 2027-01-04
✓   0.9s status  reading manifests · 1 changed
✓  18.4s status  deploy 2/14 · revision 8
✓  22.9s admin   deploy 3/14 · revision 31
✓  31.0s auth    deploy 4/14 · revision 19
",
    );

    run.assert_drawn(ROOM, "");
}

#[test]
fn low_screens() {
    let run = deploy_many(Run::live());

    let size = |rows| Size { columns: 79, rows };

    run.assert_drawn(
        size(3),
        "
▸  30.3s api     building › compiling 148/214 · serde_derive
         … and 9 more
⠧  31.4s ship deploy ━━━━━─────────────── 4/14
",
    );

    run.assert_drawn(size(1), "⠧  31.4s ship deploy ━━━━━─────────────── 4/14\n");

    run.assert_drawn(size(0), "");
}

#[test]
fn narrow_terminals() {
    let mut run = Run::live();
    run.at(300);
    let group = run.group("deploy", 14);

    for _ in 0..4 {
        let task = run.task(group, "a");
        run.ok(task, "");
    }

    run.at(1400);
    let billing = run.task(group, "eu-north-billing-worker");
    let building = run.step(billing, "building");
    let compiling = run.step(building, "compiling");
    run.items(compiling, 61, 187);
    run.activity(compiling, "ring");
    run.at(26_800);
    let web = run.task(group, "web");
    let uploading = run.step(web, "uploading");
    let image = run.step(uploading, "image");
    run.bytes(image, 31_500_000, 48_200_000);
    run.at(31_700);

    let size = |columns| Size { columns, rows: 23 };

    run.assert_drawn(
        size(47),
        "
▸  30.3s …billing-worker compiling 61/187 · ri…
▸   4.9s web             image 31.5 MB/48.2 MB
⠧  31.4s ship deploy ━━━━━─────────────── 4/14
",
    );

    run.assert_drawn(
        size(30),
        "
▸  30.3s …ng-worker compiling…
▸   4.9s web        image 31.…
⠧  31.4s ship deploy 4/14
",
    );

    run.assert_drawn(size(1), "…\n…\n…\n");
    run.assert_drawn(size(0), "\n\n\n\n");
}

#[test]
fn wide_characters() {
    let mut run = Run::live();
    let group = run.group("deploy", 3);
    let a = run.task(group, "日本語");
    let b = run.task(group, "api");
    run.step(b, "読み込み中");
    run.ok(a, "完了");
    run.assert_kept("✓   0.0s 日本語 deploy 1/3 · 完了\n");

    run.assert_drawn(
        ROOM,
        "
▸   0.0s api    読み込み中
⠋   0.0s ship deploy ━━━━━━────────────── 1/3
",
    );

    let size = Size {
        columns: 20,
        rows: 23,
    };

    run.assert_drawn(size, "▸   0.0s api    読…\n⠋   0.0s ship deplo…\n");
}

/// Two tasks, the second of which has a name too long to pad the others to.
fn deploy_long_name(mut run: Run) -> Run {
    let group = run.group("deploy", 3);
    let api = run.task(group, "api");
    let long = run.task(group, "link /home/u/cfg/nvim/init.vim");
    run.ok(api, "one");
    run.found(
        long,
        Diagnostic::warning("kept as it was\nsince it differs"),
    );
    run.ok(long, "two");
    let web = run.task(group, "web");
    run.ok(web, "three");
    run
}

#[test]
fn long_task_names_are_not_padded_to_when_plain() {
    let mut run = deploy_long_name(Run::plain());

    // The column is 24 wide, and a longer name is written in full.
    run.assert_kept(
        "
✓   0.0s api                      deploy 1/3 · one
!   warn link /home/u/cfg/nvim/init.vim kept as it was
                                  since it differs
✓   0.0s link /home/u/cfg/nvim/init.vim deploy 2/3 · two · 1 warning
✓   0.0s web                      deploy 3/3 · three
",
    );
}

#[test]
fn long_task_names_are_not_padded_to_when_live() {
    let mut run = Run::live();

    run.renderer.resize(Size {
        columns: 45,
        rows: 23,
    });

    let mut run = deploy_long_name(run);

    // The column is a third of the terminal wide.
    run.assert_kept(
        "
✓   0.0s api             deploy 1/3 · one
!   warn link /home/u/cfg/nvim/init.vim kept as it was
                         since it differs
✓   0.0s link /home/u/cfg/nvim/init.vim deploy 2/3 · two · 1 warning
✓   0.0s web             deploy 3/3 · three
",
    );
}

/// Three services, of which `api` fails. The error is passed on by every level.
fn deploy_failing(mut run: Run) -> Run {
    run.at(200);
    let group = run.group("deploy", 3);
    let api = run.task(group, "api");
    let web = run.task(group, "web");
    let billing = run.task(group, "billing");
    run.at(1600);
    let building = run.step(api, "building");
    let compiling = run.step(building, "compiling");
    let billing_building = run.step(billing, "building");
    let billing_compiling = run.step(billing_building, "compiling");
    run.items(billing_compiling, 88, 187);
    run.activity(billing_compiling, "tokio");
    run.at(1900);
    let web_building = run.step(web, "building");
    let web_compiling = run.step(web_building, "compiling");
    run.items(web_compiling, 97, 214);
    run.activity(web_compiling, "syn");
    run.output(compiling, COMPILER);
    run.at(14_300);
    run.fail(compiling, &cannot_compile());
    run.fail(building, &cannot_compile());
    run.fail(api, &cannot_compile());
    run.at(14_500);

    run.assert_kept(
        "
✗  12.7s api     building › compiling · cannot compile `api`
   cause api     `cargo build --release` exited with 101
error[E0432]: unresolved import `crate::queue::Retry`
 --> api/src/jobs.rs:4:5
  |
4 | use crate::queue::Retry;
  |     ^^^^^^^^^^^^^^^^^^^ no `Retry` in `queue`

error: could not compile `api` (lib) due to 1 previous error
Hint: run `ship build api` to build it without deploying
✗  14.1s api     deploy 1/3 · failed
",
    );

    run.assert_drawn(
        ROOM,
        if run.renderer.options.live {
            "
▸  12.6s web     building › compiling 97/214 · syn
▸  12.9s billing building › compiling 88/187 · tokio
⠴  14.3s ship deploy ━━━━━━────────────── 1/3 · 1 failed
"
        } else {
            ""
        },
    );

    for id in [web_compiling, web_building, billing_compiling] {
        run.ok(id, "");
    }

    run.ok(billing_building, "");
    run.kept.clear();
    run.at(41_200);
    run.ok(web, "revision 42");
    run.at(52_700);
    run.ok(billing, "revision 8");
    run.at(52_800);
    run.end_group(group);
    run
}

#[test]
fn a_task_which_fails() {
    for run in [Run::live(), Run::plain()] {
        deploy_failing(run).assert_kept(
            "
✓  41.0s web     deploy 2/3 · revision 42
✓  52.5s billing deploy 3/3 · revision 8
✗  error api     cannot compile `api`: `cargo build --release` exited with 101
Hint: run `ship build api` to build it without deploying
✗  52.6s ship deploy · 2 ok · 1 failed
",
        );
    }
}

#[test]
fn messages_in_front_are_told() {
    let mut run = Run::live();
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let building = run.step(api, "building");
    let compiling = run.step(building, "compiling");
    run.fail(compiling, &failure(&["c", "d"], &["h1"]));
    run.fail(building, &failure(&["b", "c", "d"], &["h1"]));
    run.fail(api, &failure(&["a", "b", "c", "d"], &["h1", "h2"]));
    run.end_group(group);

    run.assert_kept(
        "
✗   0.0s api building › compiling · c
   cause api d
Hint: h1
✗   0.0s api building · b
✗   0.0s api deploy 1/2 · a
Hint: h2
✗  error api a: b: c: d
Hint: h1
Hint: h2
✗   0.0s ship deploy · 1 failed · 1 not started
",
    );

    // What the application ends with was told, except for what is in front.
    let told = run.renderer.error(&failure(&["a", "b", "c", "d"], &[]));
    run.keep(told);
    run.assert_kept("");
    let told = run
        .renderer
        .error(&failure(&["x", "a", "b", "c", "d"], &[]));
    run.keep(told);
    run.assert_kept("✗  error x\n");
}

#[test]
fn one_task_which_fails() {
    let mut run = Run::live();
    let group = run.group("deploy", 1);
    let api = run.task(group, "api");
    let building = run.step(api, "building");
    run.at(12_700);
    run.output(building, "half a line");
    run.fail(building, &cannot_compile());
    run.fail(api, &cannot_compile());
    run.at(14_100);
    run.end_group(group);

    run.assert_kept(
        "
✗  12.7s building · cannot compile `api`
   cause `cargo build --release` exited with 101
half a line
Hint: run `ship build api` to build it without deploying
✗  14.1s ship deploy api · failed
",
    );

    // Without a step which says why.
    let group = run.group("deploy", 1);
    let api = run.task(group, "api");
    run.fail(api, &cannot_compile());
    run.end_group(group);

    run.assert_kept(
        "
✗   0.0s ship deploy api · cannot compile `api`
   cause `cargo build --release` exited with 101
Hint: run `ship build api` to build it without deploying
",
    );
}

#[test]
fn a_result_can_say_what_went_wrong() {
    let mut run = Run::plain();
    let group = run.group("test", 2);
    let api = run.task(group, "api");
    let step = run.step(api, "testing");
    run.tell(step, Feedback::Result(String::from("exit code 1")));
    run.end(step, Outcome::Failed(None));
    run.end(api, Outcome::Failed(None));
    run.end_group(group);

    run.assert_kept(
        "
✗   0.0s api testing · exit code 1
✗   0.0s api test 1/2 · failed
✗  error api exit code 1
✗   0.0s ship test · 1 failed · 1 not started
",
    );
}

#[test]
fn an_error_outside_of_any_task() {
    let mut run = Run::live();

    let lines = run.renderer.error(&failure(
        &["cannot read `ship.toml`", "expected `=` on line 14"],
        &["run `ship check` to find everything wrong with it"],
    ));

    run.keep(lines);

    run.assert_kept(
        "
✗  error cannot read `ship.toml`
   cause expected `=` on line 14
Hint: run `ship check` to find everything wrong with it
",
    );
}

fn deploy_skipping_itself(mut run: Run) -> Run {
    let group = run.group("deploy", 2);
    let ledger = run.task(group, "ledger");
    let api = run.task(group, "api");
    let node = ledger;
    let reason = String::from("frozen until 2027-01-04");
    run.apply(Change::TaskSkipped { node, reason });
    run.ok(ledger, "");
    let fetching = run.step(api, "fetching");
    run.at(2000);
    run.ok(fetching, "");
    let node = run.step(api, "checking");
    let reason = String::from("version 1.8.2 is already deployed");
    run.apply(Change::TaskSkipped { node, reason });
    run.ok(node, "");
    run.ok(api, "");
    run.end_group(group);
    run
}

#[test]
fn skipped_from_within() {
    deploy_skipping_itself(Run::plain()).assert_kept(
        "
○        ledger deploy 1/2 · skipped: frozen until 2027-01-04
✓   2.0s api    fetching
○        api    deploy 2/2 · skipped: version 1.8.2 is already deployed
✓   2.0s ship deploy · 2 skipped
",
    );

    deploy_skipping_itself(Run::live()).assert_kept(
        "
○        ledger deploy 1/2 · skipped: frozen until 2027-01-04
○        api    deploy 2/2 · skipped: version 1.8.2 is already deployed
✓   2.0s ship deploy · 2 skipped
",
    );
}

fn deploy_skipping(mut run: Run) -> Run {
    let group = run.group("deploy", 2);
    let web = run.task(group, "web");
    let api = run.task(group, "api");
    let uploading = run.step(web, "uploading");
    let assets = run.step(uploading, "assets");
    run.skip(assets, "nothing changed");
    let image = run.step(uploading, "image");
    run.ok(image, "");
    run.ok(uploading, "");
    run.at(12_000);
    run.ok(web, "revision 42");
    let checking = run.step(api, "checking");
    run.skip(checking, "version 1.8.2 is already deployed");
    run.at(14_200);
    // It only had steps which were skipped.
    run.ok(api, "");
    run.end_group(group);
    run
}

#[test]
fn skipped() {
    deploy_skipping(Run::plain()).assert_kept(
        "
○        web uploading › assets · skipped: nothing changed
✓  12.0s web deploy 1/2 · revision 42
○        api checking · skipped: version 1.8.2 is already deployed
○        api deploy 2/2 · skipped: version 1.8.2 is already deployed
✓  14.2s ship deploy · 1 ok · 1 skipped
",
    );

    deploy_skipping(Run::live()).assert_kept(
        "
✓  12.0s web deploy 1/2 · revision 42
○        api deploy 2/2 · skipped: version 1.8.2 is already deployed
✓  14.2s ship deploy · 1 ok · 1 skipped
",
    );
}

#[test]
fn cancelled() {
    for mut run in [Run::live(), Run::plain()] {
        run.at(800);
        let group = run.group("deploy", 5);
        let status = run.task(group, "status");
        let api = run.task(group, "api");
        let web = run.task(group, "web");
        run.at(1900);
        let building = run.step(api, "building");
        let compiling = run.step(building, "compiling");
        run.items(compiling, 151, 214);
        run.activity(compiling, "serde_json");
        run.at(19_200);
        run.ok(status, "revision 8");
        run.at(27_300);
        let uploading = run.step(web, "uploading");
        let image = run.step(uploading, "image");
        run.bytes(image, 34_000_000, 48_200_000);
        run.at(32_700);
        run.renderer.stop();

        run.assert_drawn(
            ROOM,
            if run.renderer.options.live {
                "
▸  30.8s api    building › compiling 151/214 · serde_json
▸   5.4s web    uploading › image 34.0 MB/48.2 MB
⠧  31.9s ship deploy ━━━━──────────────── 1/5 · stopping, ^C again to stop now
"
            } else {
                ""
            },
        );

        run.at(32_800);
        // Each guard is dropped by itself.
        run.end(compiling, Outcome::Cancelled);
        run.end(building, Outcome::Cancelled);
        run.end(api, Outcome::Cancelled);
        run.at(32_900);
        run.end(web, Outcome::Cancelled);
        run.at(33_000);
        let lines = run.renderer.finish(run.now);
        run.keep(lines);

        run.assert_kept(
            "
✓  18.4s status deploy 1/5 · revision 8
■  32.0s api    deploy · cancelled in building › compiling
■  32.1s web    deploy · cancelled in uploading › image
■  32.2s ship deploy · 1 ok · 2 cancelled · 2 not started
",
        );
    }
}

#[test]
fn one_task_cancelled() {
    let mut run = Run::live();
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    run.step(web, "building");
    let lines = run.renderer.finish(Duration::from_secs(2));
    run.keep(lines);
    run.assert_kept("■   2.0s ship deploy web · cancelled in building\n");
}

fn log_events(verbosity: Verbosity) -> Run {
    let mut run = Run::new(false, verbosity);

    let outside = event(
        Level::Info,
        "ship",
        "using the settings in `ship.toml`",
        &[],
    );

    run.apply(Change::Log {
        node: None,
        event: outside,
    });

    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let mut spans = event(Level::Debug, "ship_image", "fetched", &[("bytes", "81920")]);

    for (name, fields) in [("pull", &[("image", "api")][..]), ("layer", &[("n", "3")])] {
        spans.spans.push(Span {
            name: name.to_owned(),
            fields: fields.iter().map(field).collect(),
        });
    }

    for event in [
        event(
            Level::Info,
            "ship::image",
            "using cached layers",
            &[("count", "12")],
        ),
        event(
            Level::Warn,
            "ship_image",
            "connection reset, trying again",
            &[("attempt", "2"), ("of", "3")],
        ),
        event(
            Level::Error,
            "ship",
            "health check failed",
            &[("status", "503")],
        ),
        event(
            Level::Warn,
            "hyper_util::client",
            "connection closed early",
            &[],
        ),
        spans,
        event(Level::Trace, "shipping", "", &[("a", "1")]),
    ] {
        let node = Some(api);
        run.apply(Change::Log { node, event });
    }

    run
}

#[test]
fn log_events_are_shown() {
    log_events(Verbosity::Normal).assert_kept(
        "
    info using the settings in `ship.toml`
    info api using cached layers  count=12
!   warn api connection reset, trying again  attempt=2 of=3
✗  error api health check failed  status=503
!   warn api hyper_util::client: connection closed early
   debug api fetched  bytes=81920
   trace api shipping: a=1
",
    );
}

#[test]
fn log_events_in_full() {
    log_events(Verbosity::Debug).assert_kept(
        "
    info ship: using the settings in `ship.toml`
    info api ship::image: using cached layers  count=12
!   warn api ship_image: connection reset, trying again  attempt=2 of=3
✗  error api ship: health check failed  status=503
!   warn api hyper_util::client: connection closed early
   debug api ship_image: pull{image=api} › layer{n=3}: fetched  bytes=81920
   trace api shipping: a=1
",
    );
}

#[test]
fn log_events_which_are_late_have_no_task() {
    let mut run = Run::plain();
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    run.ok(api, "");
    run.kept.clear();
    let event = event(Level::Info, "ship", "late", &[]);
    let node = Some(api);
    run.apply(Change::Log { node, event });
    run.assert_kept("    info late\n");
}

fn unknown_key() -> Diagnostic {
    Diagnostic::error("unknown key `tiemout`")
        .rule("unknown-key")
        .file("services/web.toml")
        .line(14)
        .column(1)
        .hint("did you mean `timeout`?")
}

fn unpinned_image() -> Diagnostic {
    Diagnostic::warning("image has no digest")
        .rule("unpinned-image")
        .file("services/api.toml")
        .line(3)
        .column(12)
        .note("`latest` has changed 4 times in the last week")
        .hint("run `ship pin api` to keep it at what it is now")
}

fn check_services(mut run: Run) -> Run {
    let group = run.group("check", 2);
    let web = run.task(group, "web");
    let api = run.task(group, "api");
    run.at(400);
    run.found(web, unknown_key());
    run.ok(web, "");
    run.found(api, unpinned_image());
    run.ok(api, "");
    run.end_group(group);
    run
}

#[test]
fn diagnostics() {
    for live in [true, false] {
        for verbosity in [Verbosity::Normal, Verbosity::Quiet] {
            check_services(Run::new(live, verbosity)).assert_kept(
                "
✗  error web unknown key `tiemout` (unknown-key)
      at web services/web.toml:14:1
Hint: did you mean `timeout`?
!   warn api image has no digest (unpinned-image)
      at api services/api.toml:3:12
    note api `latest` has changed 4 times in the last week
Hint: run `ship pin api` to keep it at what it is now
✗   0.4s ship check · 1 error · 1 warning
",
            );
        }
    }
}

#[test]
fn tasks_say_what_they_found_if_they_have_a_line() {
    let mut run = Run::plain();
    let group = run.group("check", 4);
    let [web, api, db, log] = ["web", "api", "db", "log"].map(|name| run.task(group, name));
    run.at(400);
    run.found(web, Diagnostic::error("a"));
    run.found(web, Diagnostic::error("b"));
    run.ok(web, "3 files");
    run.found(api, Diagnostic::warning("c"));
    run.fail(api, &failure(&["cannot read `api.toml`"], &[]));
    run.ok(db, "");
    run.found(log, Diagnostic::warning("d"));
    run.skip(log, "not used");
    run.kept.clear();
    run.end_group(group);

    run.assert_kept(
        "
✗  error api cannot read `api.toml`
✗   0.4s ship check · 1 skipped · 1 failed · 2 errors · 2 warnings
",
    );

    let mut run = check_services(Run::new(false, Verbosity::Verbose));
    run.kept.retain(|line| line.contains("check"));

    run.assert_kept(
        "
✗   0.4s web check 1/2 · 1 error
✓   0.4s api check 2/2 · 1 warning
✗   0.4s ship check · 1 error · 1 warning
",
    );
}

#[test]
fn diagnostics_of_one_task() {
    let mut run = Run::plain();
    let group = run.group("check", 1);
    let web = run.task(group, "web");
    let parsing = run.step(web, "parsing");
    run.at(400);
    run.found(parsing, Diagnostic::error("unknown key").file("web.toml"));
    run.ok(parsing, "");
    run.ok(web, "12 keys");
    run.end_group(group);

    run.assert_kept(
        "
✗  error unknown key
      at web.toml
✗   0.4s parsing · 1 error
✗   0.4s ship check web · 12 keys · 1 error
",
    );
}

#[test]
fn a_skipped_task_which_found_an_error() {
    let mut run = Run::new(false, Verbosity::Quiet);
    let group = run.group("check", 1);
    let web = run.task(group, "web");
    run.found(web, Diagnostic::error("unknown key"));
    run.skip(web, "nothing to deploy");
    run.end_group(group);

    run.assert_kept(
        "
✗  error unknown key
✗   0.0s ship check web · skipped: nothing to deploy · 1 error
",
    );
}

#[test]
fn diagnostics_outside_of_any_task() {
    let mut run = Run::plain();
    run.found(None, Diagnostic::warning("old settings"));
    let group = run.group("check", 2);
    run.found(None, Diagnostic::error("no services"));
    run.at(400);
    run.end_group(group);
    let lines = run.renderer.finish(run.now);
    run.keep(lines);

    run.assert_kept(
        "
!   warn old settings
✗  error no services
✗   0.4s ship check · 2 not started · 1 error
✓   0.4s ship · 1 warning
",
    );

    let lines = run.renderer.finish(run.now);
    run.keep(lines);
    run.assert_kept("");
}

fn changed_files() -> Diagnostic {
    Diagnostic::error("game has changed:\r\n  game.ini (modified)\r\n  hats.dat (added)\r\n\r\n")
        .rule("changed")
        .file("game.toml")
        .note("they were kept:\n\n  as they are\n")
        .hint("pass `--force` to remove them")
}

#[test]
fn lines_after_the_first_of_a_diagnostic_are_kept() {
    for live in [true, false] {
        let mut run = Run::new(live, Verbosity::Normal);
        let group = run.group("remove", 2);
        let game = run.task(group, "game");
        run.task(group, "mods");
        run.found(game, changed_files());

        run.assert_kept(
            "
✗  error game game has changed: (changed)
                game.ini (modified)
                hats.dat (added)
      at game game.toml
    note game they were kept:

                as they are
Hint: pass `--force` to remove them
",
        );

        run.found(None, changed_files());

        run.assert_kept(
            "
✗  error game has changed: (changed)
           game.ini (modified)
           hats.dat (added)
      at game.toml
    note they were kept:

           as they are
Hint: pass `--force` to remove them
",
        );
    }
}

#[test]
fn diagnostics_which_are_late_are_counted() {
    let mut run = Run::plain();
    let group = run.group("check", 2);
    let web = run.task(group, "web");
    run.task(group, "api");
    run.ok(web, "");
    run.kept.clear();
    run.found(web, Diagnostic::error("too late"));
    run.assert_kept("✗  error too late\n");
    assert_eq!(run.renderer.state.group(group).unwrap().found.errors, 1);
}

#[test]
fn a_result_after_diagnostics() {
    for (diagnostic, last) in [
        (Diagnostic::warning("a"), ""),
        (
            Diagnostic::error("a"),
            "✗   0.0s ship check web · 1 error\n",
        ),
    ] {
        let mut run = Run::plain();
        let group = run.group("check", 1);
        let web = run.task(group, "web");
        run.found(web, diagnostic);
        run.kept.clear();
        run.ok(web, "");
        run.apply(Change::GroupEnded { id: group });
        run.apply(Change::Printed {
            node: None,
            printed: Printed::List(List::new(["web"])),
        });
        let lines = run.renderer.finish(run.now);
        run.keep(lines);
        run.assert_kept(last);
    }
}

#[test]
fn diagnostics_cannot_take_over_the_terminal() {
    let mut run = Run::plain();

    let diagnostic = Diagnostic::warning("a\x1b[2Jb\nc")
        .rule("d\re")
        .file("f\x07g")
        .note("h\ni")
        .hint("j\x1bk");

    run.found(None, diagnostic);

    run.assert_kept(
        "
!   warn a [2Jb (d e)
         c
      at f g
    note h
         i
Hint: j k
",
    );
}

#[test]
fn warnings_and_hints() {
    let mut run = Run::live();
    run.tell(None, Feedback::Warning(Warning::new("no settings")));
    run.hint(None, "run `ship init`");
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let step = run.step(api, "checking");
    run.tell(step, Feedback::Warning(Warning::new("image is old")));
    run.hint(step, "run `ship pin api`");
    // A step only leaves a line here since it has a hint.
    run.ok(step, "");
    run.hint(api, "run `ship pin api`");
    run.ok(api, "");

    run.assert_kept(
        "
!   warn no settings
Hint: run `ship init`
!   warn api image is old
✓   0.0s api checking
Hint: run `ship pin api`
✓   0.0s api deploy 1/2
",
    );
}

/// Notes outside of any task, in a step of one of many and with several lines.
fn take_notes(mut run: Run) -> Run {
    run.note(None, "using the settings in `ship.toml`");
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let step = run.step(api, "linking");
    run.note(step, "logging into moore");
    run.note(step, "target/api -> /usr/bin/api\n  (replaced)\n\n");
    run.ok(step, "");
    run.ok(api, "");
    run
}

#[test]
fn notes_stay() {
    for mut run in [take_notes(Run::live()), take_notes(Run::plain())] {
        run.assert_kept(
            "
    note using the settings in `ship.toml`
    note api logging into moore
    note api target/api -> /usr/bin/api
               (replaced)
✓   0.0s api deploy 1/2
",
        );
    }
}

#[test]
fn notes_are_left_out_when_quiet() {
    take_notes(Run::new(false, Verbosity::Quiet)).assert_kept("");
}

#[test]
fn a_note_ends_a_row_of_warnings() {
    let mut run = Run::plain();
    run.warn(None, "slow");
    run.warn(None, "slow");
    run.note(None, "trying again");
    run.warn(None, "slow");
    run.assert_kept(
        "
!   warn slow
!   warn slow · 2 times
    note trying again
!   warn slow
",
    );
}

#[test]
fn hints_of_a_warning_are_below_it() {
    let mut run = Run::live();
    run.warn_with(None, "no settings", &["run `ship init`"]);
    let group = run.group("deploy", 1);
    let api = run.task(group, "api");
    let step = run.step(api, "switching traffic");
    run.warn_with(step, "one was slow", &["look at the logs", "add a replica"]);
    run.assert_kept(
        "
!   warn no settings
Hint: run `ship init`
!   warn one was slow
Hint: look at the logs
Hint: add a replica
",
    );

    run.ok(step, "revision 42");
    run.assert_kept("✓   0.0s switching traffic · revision 42\n");
}

#[test]
fn output_is_as_it_arrives_with_one_task() {
    let mut run = Run::new(true, Verbosity::Verbose);
    let group = run.group("deploy", 1);
    let api = run.task(group, "api");
    let step = run.step(api, "building");
    run.output(step, "one\n  tw");
    run.assert_kept("one\n");
    run.output(step, "o\n\nthree");
    run.assert_kept("  two\n\n");
    run.end(step, Outcome::Failed(None));
    run.assert_kept("three\n✗   0.0s building · failed\n");
}

#[test]
fn output_is_in_one_piece_with_many_tasks() {
    let mut run = Run::new(true, Verbosity::Verbose);
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let web = run.task(group, "web");
    let a = run.step(api, "building");
    let b = run.step(web, "building");
    run.output(a, "a1\n");
    run.output(b, "b1\n");
    run.output(a, "a2\n");
    run.assert_kept("");
    run.ok(a, "");
    run.assert_kept("✓   0.0s api building\na1\na2\n");
    run.end(web, Outcome::Cancelled);
    run.assert_kept("■   0.0s web deploy · cancelled in building\nb1\n");
}

#[test]
fn output_is_left_out_if_all_went_well() {
    let mut run = Run::plain();
    run.output(None, "outside\n");
    let group = run.group("deploy", 1);
    let api = run.task(group, "api");
    run.output(api, "fine\n");
    run.ok(api, "");
    run.end_group(group);
    run.assert_kept("✓   0.0s ship deploy api\n");
}

#[test]
fn a_step_outside_of_any_task() {
    let mut run = Run::live();
    let group = run.group("building", 1);
    let task = run.task(group, "building");
    run.items(task, 3, None);
    run.activity(task, "docs/install.md");
    run.assert_drawn(ROOM, "⠋   0.0s ship building 3 · docs/install.md\n");

    let step = run.step(task, "linking");

    run.assert_drawn(
        ROOM,
        "
▸   0.0s linking
⠋   0.0s ship building
",
    );

    run.ok(step, "");

    run.apply(Change::Ended {
        id: task,
        outcome: Outcome::Ok,
        took: Some(Duration::from_millis(1500)),
    });

    run.end_group(group);
    run.assert_kept("✓   1.5s ship building\n");
}

#[test]
fn several_groups() {
    let mut run = Run::live();
    let one = run.group("fetch", 1);
    let index = run.task(one, "index");
    run.step(index, "reading");
    let two = run.group("deploy", None);
    let web = run.task(two, "web");
    run.bytes(web, 500, None);

    run.assert_drawn(
        ROOM,
        "
▸   0.0s index reading
▸   0.0s web   deploy 500 B
⠋   0.0s ship fetch index
⠋   0.0s ship deploy 0
",
    );

    run.ok(web, "");
    run.end_group(two);
    run.ok(index, "");
    run.end_group(one);

    run.assert_kept(
        "
✓   0.0s web   deploy 1
✓   0.0s ship deploy · 1 ok
✓   0.0s ship fetch index
",
    );
}

#[test]
fn a_result_takes_the_place_of_the_last_line() {
    let list = || Change::Printed {
        node: None,
        printed: Printed::List(List::new(["web"])),
    };

    let mut run = Run::live();
    let id = run.group("list", 1);
    let task = run.task(id, "services");
    run.ok(task, "");
    run.apply(Change::GroupEnded { id });
    run.assert_kept("");
    run.assert_drawn(ROOM, "✓   0.0s ship list services\n");
    run.apply(list());
    run.assert_drawn(ROOM, "");
    let lines = run.renderer.finish(run.now);
    run.keep(lines);
    run.assert_kept("");

    // It can also be printed while the group still runs.
    for total in [1, 2] {
        let mut run = Run::plain();
        let id = run.group("list", total);
        let task = run.task(id, "services");
        let step = run.step(task, "reading");
        run.apply(list());
        run.ok(step, "");
        run.ok(task, "");
        run.kept.clear();
        run.apply(Change::GroupEnded { id });
        let lines = run.renderer.finish(run.now);
        run.keep(lines);
        run.assert_kept("");
    }

    // What went wrong is told with a result as well.
    let id = run.group("list", 2);
    let task = run.task(id, "services");
    run.end(task, Outcome::Failed(None));
    run.apply(Change::GroupEnded { id });

    run.assert_kept(
        "
✗   0.0s services list 1/2 · failed
✗  error services failed
✗   0.0s ship list · 1 failed · 1 not started
",
    );

    // Without one the line is there at the end, or before whatever is next.
    let mut run = Run::live();

    for name in ["fetch", "deploy"] {
        let id = run.group(name, 0);
        run.apply(Change::GroupEnded { id });
    }

    run.assert_kept("✓   0.0s ship fetch\n");
    let lines = run.renderer.finish(run.now);
    run.keep(lines);
    run.assert_kept("✓   0.0s ship deploy\n");
}

#[test]
fn several_groups_keep_their_lines_with_a_result() {
    let mut run = Run::plain();

    for name in ["fetching", "counting"] {
        let id = run.group(name, 1);
        let task = run.task(id, name);
        run.ok(task, "");
        run.apply(Change::GroupEnded { id });
    }

    let list = List::new(["web"]);
    run.apply(Change::Printed {
        node: None,
        printed: Printed::List(list),
    });
    let lines = run.renderer.finish(run.now);
    run.keep(lines);

    run.assert_kept(
        "
✓   0.0s ship fetching
✓   0.0s ship counting
",
    );
}

#[test]
fn hints_of_what_was_dropped_by_an_error() {
    let mut run = Run::live();
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let step = run.step(api, "pushing");
    run.output(step, "denied\n");
    run.hint(step, "run `ship login`");
    run.end(step, Outcome::Cancelled);
    run.fail(api, &failure(&["no access"], &[]));

    run.assert_kept(
        "
✗   0.0s api deploy 1/2 · no access
denied
Hint: run `ship login`
",
    );
}

#[test]
fn more_tasks_than_there_were_meant_to_be() {
    let mut run = Run::live();
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    run.ok(web, "revision 42");
    run.assert_kept("");
    run.assert_drawn(ROOM, "⠋   0.0s ship deploy web\n");
    run.task(group, "api");
    run.assert_kept("✓   0.0s web deploy 1/2 · revision 42\n");

    run.assert_drawn(
        ROOM,
        "
▸   0.0s api deploy
⠋   0.0s ship deploy ━━━━━━━━━━────────── 1/2
",
    );
}

#[test]
fn reminders_come_less_and_less() {
    let mut run = Run::plain();
    let group = run.group("deploy", 2);
    let web = run.task(group, "web");
    let step = run.step(web, "switching traffic");
    run.activity(step, "waiting for 2 of 3 replicas");

    for seconds in 0..300 {
        run.at(seconds * 1000);
        let lines = run.renderer.remind(run.now);
        run.keep(lines);
    }

    run.assert_kept(
        "
▸  30.0s web switching traffic · waiting for 2 of 3 replicas
▸  1m00s web switching traffic · waiting for 2 of 3 replicas
▸  2m00s web switching traffic · waiting for 2 of 3 replicas
▸  4m00s web switching traffic · waiting for 2 of 3 replicas
",
    );
}

#[test]
fn colours() {
    let mut run = Run::live();
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let step = run.step(api, "building");
    run.items(step, 1, 2);

    let render = |line: &Line| line.render(Some(Accent::Magenta));
    let lines = run.renderer.draw(ROOM, run.now);
    let lines = lines.iter().map(render).collect::<Vec<_>>();

    let expected = [
        "\x1b[1;35m▸\x1b[0m   \x1b[90m0.0s\x1b[0m \x1b[36mapi\x1b[0m building \x1b[90m1/2\x1b[0m",
        "\x1b[1;35m⠋\x1b[0m   \x1b[90m0.0s\x1b[0m \x1b[1;35mship\x1b[0m \x1b[1mdeploy\x1b[0m \
         \x1b[90m────────────────────\x1b[0m \x1b[90m0/2\x1b[0m",
    ];

    assert_eq!(lines, expected);
    assert_eq!(render(&hint_line("a")), "\x1b[1;34mHint:\x1b[0m a");
}

impl Run {
    fn quill(live: bool, verbosity: Verbosity) -> Self {
        let mut run = Self::new(live, verbosity);
        run.renderer.options.name = String::from("quill");
        run
    }

    fn watch(&mut self, name: &str) -> (GroupId, NodeId) {
        let group = self.group(name, 1);
        let id = self.ids.node();
        let name = name.to_owned();
        self.apply(Change::WatchStarted { id, group, name });
        (group, id)
    }

    fn up(&mut self, id: NodeId, address: Option<&str>) {
        let address = address.map(str::to_owned);
        self.apply(Change::Up { id, address });
    }

    fn watching(&mut self, id: NodeId, paths: &[&str]) {
        let paths = paths.iter().map(|p| (*p).to_owned()).collect();
        self.apply(Change::Watching { id, paths });
    }

    fn forwarding(&mut self, id: NodeId, from: &str, to: &str) {
        let (from, to) = (from.to_owned(), to.to_owned());
        let route = Route { from, to };
        self.apply(Change::Forwarding { id, route });
    }

    fn build(&mut self, watch: NodeId, trigger: Option<&str>) -> NodeId {
        let id = self.ids.node();

        self.apply(Change::BuildStarted {
            id,
            watch,
            name: String::from("build"),
            trigger: trigger.map(str::to_owned),
        });

        id
    }

    /// A build with a step in it, which takes some time.
    fn built(&mut self, watch: NodeId, trigger: &str, millis: u64, result: &str) {
        let build = self.build(watch, Some(trigger));
        let step = self.step(build, "rendering");
        self.wait(millis);
        self.ok(step, "");
        self.ok(build, result);
    }

    fn wait(&mut self, millis: u64) {
        self.now = self.now.saturating_add(Duration::from_millis(millis));
    }

    fn remind(&mut self) {
        let lines = self.renderer.remind(self.now);
        self.keep(lines);
    }

    fn note(&mut self, node: impl Into<Option<NodeId>>, note: &str) {
        self.tell(node, Feedback::Note(note.to_owned()));
    }

    fn warn(&mut self, node: impl Into<Option<NodeId>>, warning: &str) {
        self.tell(node, Feedback::Warning(Warning::new(warning)));
    }

    fn warn_with(&mut self, node: impl Into<Option<NodeId>>, warning: &str, hints: &[&str]) {
        let hints = hints.iter().map(|h| (*h).to_owned()).collect();
        let message = warning.to_owned();
        self.tell(node, Feedback::Warning(Warning { message, hints }));
    }
}

const ADDRESS: Option<&str> = Some("http://127.0.0.1:8080");

fn no_theme() -> Failure {
    failure(
        &[
            "cannot render `docs/tasks.md`",
            "there is no theme named `slate`",
        ],
        &["run `quill themes` to list them"],
    )
}

/// Up, with a first build and a second one.
fn serve(live: bool) -> (Run, GroupId, NodeId) {
    let mut run = Run::quill(live, Verbosity::Normal);
    let (group, serve) = run.watch("serve");
    let build = run.build(serve, None);
    let step = run.step(build, "rendering");
    run.wait(2300);
    run.ok(step, "");
    run.ok(build, "48 pages");
    run.up(serve, ADDRESS);
    run.at(200_000);
    run.built(serve, "docs/install.md changed", 600, "1 page");
    (run, group, serve)
}

#[test]
fn keeps_running_live() {
    let (mut run, _, serve) = serve(true);

    run.assert_kept(
        "
✓   2.3s build · 48 pages
✓   0.6s build · 1 page · docs/install.md changed
",
    );

    run.at(252_000);

    run.assert_drawn(
        ROOM,
        "●  4m12s quill serve · http://127.0.0.1:8080 · waiting for changes\n",
    );

    run.at(270_800);
    let build = run.build(serve, Some("quill.toml changed"));
    let step = run.step(build, "rendering");
    run.items(step, 12, 48);
    run.activity(step, "docs/tasks.md");
    run.at(271_200);

    run.assert_drawn(
        ROOM,
        "
▸   0.4s build › rendering 12/48 · docs/tasks.md
⠹  4m31s quill serve · http://127.0.0.1:8080 · quill.toml changed
",
    );

    run.at(271_500);
    run.end(step, Outcome::Cancelled);
    run.fail(build, &no_theme());
    run.at(273_000);

    run.assert_kept(
        "
✗   0.7s build · cannot render `docs/tasks.md` · quill.toml changed
   cause there is no theme named `slate`
Hint: run `quill themes` to list them
",
    );

    run.assert_drawn(
        ROOM,
        "●  4m33s quill serve · http://127.0.0.1:8080 · serving the last good build\n",
    );
}

#[test]
fn serving_alone_is_not_waiting() {
    let mut run = Run::quill(true, Verbosity::Normal);
    let (_, serve) = run.watch("serve");
    let build = run.build(serve, None);
    run.ok(build, "");
    run.up(serve, ADDRESS);
    run.assert_drawn(ROOM, "●   0.0s quill serve · http://127.0.0.1:8080\n");

    run.up(serve, None);
    run.assert_drawn(
        ROOM,
        "●   0.0s quill serve · http://127.0.0.1:8080 · waiting for changes\n",
    );
}

#[test]
fn a_rebuild_is_waiting() {
    let mut run = Run::quill(true, Verbosity::Normal);
    let (_, serve) = run.watch("serve");
    run.up(serve, ADDRESS);
    let build = run.build(serve, Some("a.md changed"));
    run.ok(build, "");
    run.assert_drawn(
        ROOM,
        "●   0.0s quill serve · http://127.0.0.1:8080 · waiting for changes\n",
    );
}

const UP_AND_WAITING: &str = "●        quill serve · http://127.0.0.1:8080 · waiting for changes\n";

/// A watch which was built once, and is not yet up.
fn built_once() -> (Run, NodeId) {
    let mut run = Run::quill(false, Verbosity::Normal);
    let (_, serve) = run.watch("serve");
    let build = run.build(serve, None);
    run.ok(build, "");
    run.kept.clear();
    (run, serve)
}

#[test]
fn what_is_up_is_said_in_one_line() {
    for addresses in [[ADDRESS, None], [None, ADDRESS]] {
        let (mut run, serve) = built_once();

        for address in addresses {
            run.up(serve, address);
        }

        run.assert_kept("");
        run.remind();
        run.remind();
        run.assert_kept(UP_AND_WAITING);
    }

    let (mut run, serve) = built_once();
    run.up(serve, ADDRESS);
    run.up(serve, Some("http://192.168.1.4:8080"));
    run.remind();

    run.assert_kept("●        quill serve · http://127.0.0.1:8080 · http://192.168.1.4:8080\n");
}

#[test]
fn what_is_up_comes_before_what_follows_it() {
    let (mut run, serve) = built_once();
    run.up(serve, ADDRESS);
    run.up(serve, None);
    let build = run.build(serve, Some("a.md changed"));
    run.assert_kept("");
    run.ok(build, "");
    run.up(serve, Some("http://192.168.1.4:8080"));
    run.remind();

    run.assert_kept(
        "
●        quill serve · http://127.0.0.1:8080 · waiting for changes
✓   0.0s build · a.md changed
●        quill serve · http://127.0.0.1:8080 · http://192.168.1.4:8080 · waiting for changes
",
    );
}

#[test]
fn what_is_up_is_said_at_the_end() {
    let (mut run, serve) = built_once();
    run.up(serve, ADDRESS);
    run.up(serve, None);
    let lines = run.renderer.finish(run.now);
    run.keep(lines);

    let up = UP_AND_WAITING.trim_end();
    assert_eq!(run.kept.first().map(String::as_str), Some(up));
    assert_eq!(run.kept.len(), 2);
}

#[test]
fn what_is_up_comes_between_the_same_warnings() {
    let (mut run, serve) = built_once();
    run.warn(serve, "slow");
    run.warn(serve, "slow");
    run.up(serve, ADDRESS);
    run.warn(serve, "slow");

    run.assert_kept(
        "
!   warn slow
!   warn slow · 2 times
●        quill serve · http://127.0.0.1:8080
!   warn slow
",
    );
}

const API: (&str, &str) = ("/api", "http://localhost:3000/api");

#[test]
fn what_is_watched_and_forwarded_is_below_what_is_up() {
    let (mut run, serve) = built_once();
    run.watching(serve, &["docs"]);
    run.up(serve, ADDRESS);
    run.forwarding(serve, API.0, API.1);
    run.watching(serve, &["quill.toml", "docs"]);
    run.up(serve, None);
    run.assert_kept("");
    run.remind();

    run.assert_kept(
        "
●        quill serve · http://127.0.0.1:8080 · waiting for changes
         forwarding /api to http://localhost:3000/api
         watching docs, quill.toml
",
    );

    // What was said already is not new.
    run.forwarding(serve, API.0, API.1);
    run.watching(serve, &["docs"]);
    run.remind();
    run.kept.clear();

    // What is added later has the line which it is below in front of it, and is
    // the only thing said again.
    run.forwarding(serve, "/ws", "http://localhost:3000/ws");
    run.remind();

    run.assert_kept(
        "
●        quill serve · http://127.0.0.1:8080 · waiting for changes
         forwarding /ws to http://localhost:3000/ws
",
    );

    // It is not repeated with what is up.
    let build = run.build(serve, Some("a.md changed"));
    run.fail(build, &failure(&["no"], &[]));

    run.assert_kept(
        "
✗   0.0s build · no · a.md changed
●        quill serve · http://127.0.0.1:8080 · serving the last good build
",
    );
}

#[test]
fn what_is_watched_before_something_else_is_said() {
    let (mut run, serve) = built_once();
    run.up(serve, None);
    run.watching(serve, &["docs"]);
    run.warn(serve, "slow");

    run.assert_kept(
        "
●        quill serve · waiting for changes
         watching docs
!   warn slow
",
    );

    // What arrives during a build comes after it.
    let build = run.build(serve, Some("a.md changed"));
    run.watching(serve, &["quill.toml"]);
    run.assert_kept("");
    run.ok(build, "");

    run.assert_kept(
        "
✓   0.0s build · a.md changed
●        quill serve · waiting for changes
         watching quill.toml
",
    );
}

#[test]
fn what_is_watched_does_not_say_that_it_is_up() {
    for live in [false, true] {
        let mut run = Run::quill(live, Verbosity::Normal);
        let (_, serve) = run.watch("serve");
        run.watching(serve, &["docs"]);
        run.forwarding(serve, API.0, API.1);
        run.remind();
        run.assert_kept("");

        if live {
            run.assert_drawn(ROOM, "⠋   0.0s quill serve\n");
        }
    }
}

#[test]
fn many_paths_are_cut_short() {
    let paths = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];

    let (mut run, serve) = built_once();
    run.watching(serve, &paths);
    run.up(serve, None);
    run.remind();

    run.assert_kept(
        "
●        quill serve · waiting for changes
         watching a, b, c, d, e, f, g, h and 2 more
",
    );
}

#[test]
fn what_is_watched_and_forwarded_is_drawn_live() {
    let mut run = Run::quill(true, Verbosity::Quiet);
    let (_, serve) = run.watch("serve");
    run.up(serve, ADDRESS);
    run.up(serve, None);
    run.forwarding(serve, API.0, API.1);
    run.watching(serve, &["docs/pages", "docs/themes", "quill.toml"]);
    run.assert_kept("");

    run.assert_drawn(
        ROOM,
        "
●   0.0s quill serve · http://127.0.0.1:8080 · waiting for changes
         forwarding /api to http://localhost:3000/api
         watching docs/pages, docs/themes, quill.toml
",
    );

    let size = |columns, rows| Size { columns, rows };

    // A route has fewer words before it is cut short.
    run.assert_drawn(
        size(45, 23),
        "
●   0.0s http://127.0.0.1:8080 · waiting
         /api to http://localhost:3000/api
         watching docs/pages and 2 more
",
    );

    run.assert_drawn(
        size(40, 23),
        "
●   0.0s http://127.0.0.1:8080 · waiting
         /api to http://localhost:3000/…
         watching docs/pages and 2 more
",
    );

    // The line of the watch is kept when there are few rows.
    run.assert_drawn(
        size(40, 2),
        "
●   0.0s http://127.0.0.1:8080 · waiting
         /api to http://localhost:3000/…
",
    );
    run.assert_drawn(size(40, 1), "●   0.0s http://127.0.0.1:8080 · waiting\n");
}

#[test]
fn what_is_watched_is_as_quiet_as_what_is_up() {
    let mut run = Run::quill(false, Verbosity::Quiet);
    let (_, serve) = run.watch("serve");
    run.up(serve, ADDRESS);
    run.watching(serve, &["docs"]);
    run.forwarding(serve, API.0, API.1);
    run.remind();
    run.assert_kept("");
}

#[test]
fn keeps_running_on_narrow_terminals() {
    let (mut run, _, serve) = serve(true);

    let size = |columns: u16| Size {
        columns: columns - 1,
        rows: 23,
    };

    // No line which stays has the address, so this one keeps it.
    assert!(run.kept.iter().all(|line| !line.contains("http://")));

    for (columns, expected) in [
        (
            100,
            "●  3m20s quill serve · http://127.0.0.1:8080 · waiting for changes\n",
        ),
        (
            60,
            "●  3m20s quill serve · http://127.0.0.1:8080 · waiting\n",
        ),
        (48, "●  3m20s http://127.0.0.1:8080 · waiting\n"),
        (40, "●  3m20s quill serve · waiting\n"),
        (14, "●  3m20s wai…\n"),
    ] {
        run.assert_drawn(size(columns), expected);
    }

    let build = run.build(serve, Some("quill.toml changed"));
    run.assert_drawn(
        size(60),
        "▸   0.0s build\n⠦  3m20s quill serve · http://127.0.0.1:8080 · quill.toml …\n",
    );
    run.fail(build, &no_theme());

    for (columns, expected) in [
        (
            100,
            "●  3m20s quill serve · http://127.0.0.1:8080 · serving the last good build\n",
        ),
        (
            60,
            "●  3m20s quill serve · http://127.0.0.1:8080 · old build\n",
        ),
        (48, "●  3m20s http://127.0.0.1:8080 · old build\n"),
    ] {
        run.assert_drawn(size(columns), expected);
    }

    run.up(serve, Some("http://192.168.1.4:8080"));
    run.assert_drawn(
        size(60),
        "●  3m20s quill serve · http://127.0.0.1:8080 · old build\n",
    );

    run.renderer.stop();
    run.assert_drawn(
        size(60),
        "⠦  3m20s quill serve · stopping, ^C again to stop now\n",
    );
}

#[test]
fn keeps_running_plain() {
    let (mut run, group, serve) = serve(false);

    // The same again, which is told again since it is another build.
    for _ in 0..2 {
        let build = run.build(serve, Some("quill.toml changed"));
        run.wait(700);
        run.fail(build, &no_theme());
    }

    run.built(serve, "quill.toml changed", 800, "48 pages");
    run.at(2_467_000);
    run.remind();
    run.ok(serve, "");
    run.end_group(group);

    run.assert_kept(
        "
✓   2.3s build · 48 pages
●        quill serve · http://127.0.0.1:8080
✓   0.6s build · 1 page · docs/install.md changed
●        quill serve · http://127.0.0.1:8080 · waiting for changes
✗   0.7s build · cannot render `docs/tasks.md` · quill.toml changed
   cause there is no theme named `slate`
Hint: run `quill themes` to list them
●        quill serve · http://127.0.0.1:8080 · serving the last good build
✗   0.7s build · cannot render `docs/tasks.md` · quill.toml changed
   cause there is no theme named `slate`
Hint: run `quill themes` to list them
✓   0.8s build · 48 pages · quill.toml changed
●        quill serve · http://127.0.0.1:8080 · waiting for changes
✓ 41m07s quill serve · 5 builds · 2 failed
",
    );
}

#[test]
fn colours_of_what_keeps_running() {
    let (run, _, _) = serve(true);
    let lines = run.renderer.draw(ROOM, run.now);
    let lines = lines.iter().map(|l| l.render(Some(Accent::Cyan)));

    let expected = "\x1b[1;36m●\x1b[0m  \x1b[90m3m20s\x1b[0m \x1b[1;36mquill\x1b[0m \
        \x1b[1mserve\x1b[0m\x1b[90m ·\x1b[0m http://127.0.0.1:8080\x1b[90m ·\x1b[0m \
        \x1b[90mwaiting for changes\x1b[0m";

    assert_eq!(lines.collect::<Vec<_>>(), [expected]);
}

#[test]
fn stopping_is_how_it_ends() {
    let (mut run, _, serve) = serve(true);
    let build = run.build(serve, Some("a.md changed"));
    run.step(build, "rendering");
    run.wait(400);
    run.kept.clear();
    run.renderer.stop();

    run.assert_drawn(
        ROOM,
        "
▸   0.4s build › rendering
⠋  3m21s quill serve · http://127.0.0.1:8080 · stopping, ^C again to stop now
",
    );

    let lines = run.renderer.finish(run.now);
    run.keep(lines);

    run.assert_kept(
        "
■   0.4s build · cancelled in rendering · a.md changed
✓  3m21s quill serve · 3 builds · 1 cancelled
",
    );
}

#[test]
fn ending_without_being_told_to_stop() {
    for live in [false, true] {
        let mut run = Run::quill(live, Verbosity::Normal);
        let (group, serve) = run.watch("serve");
        run.built(serve, "started", 200, "");
        run.end(serve, Outcome::Cancelled);
        run.end_group(group);

        run.assert_kept(
            "
✓   0.2s build · started
■   0.2s quill serve · cancelled · 1 build
",
        );

        let mut run = Run::quill(live, Verbosity::Normal);
        let (group, serve) = run.watch("serve");
        run.fail(
            serve,
            &failure(&["port 8080 is in use"], &["pass `--port`"]),
        );
        run.end_group(group);

        run.assert_kept(
            "
✗   0.0s quill serve · port 8080 is in use
Hint: pass `--port`
",
        );
    }
}

#[test]
fn a_first_build_which_fails() {
    let mut run = Run::quill(false, Verbosity::Normal);
    let (group, serve) = run.watch("serve");
    let build = run.build(serve, None);
    let step = run.step(build, "rendering");
    run.fail(step, &no_theme());
    run.fail(build, &no_theme());

    // There is no good one to serve.
    run.up(serve, ADDRESS);

    // The error is passed on.
    run.fail(serve, &no_theme());
    run.end_group(group);
    let lines = run.renderer.error(&no_theme());
    run.keep(lines);

    run.assert_kept(
        "
✗   0.0s build › rendering · cannot render `docs/tasks.md`
   cause there is no theme named `slate`
Hint: run `quill themes` to list them
✗   0.0s build · failed
●        quill serve · http://127.0.0.1:8080
✗   0.0s quill serve · failed
",
    );
}

#[test]
fn up_without_an_address_or_builds() {
    let mut run = Run::quill(false, Verbosity::Normal);
    let (_, watch) = run.watch("watch");
    run.up(watch, None);
    run.built(watch, "a.md changed", 100, "");
    let build = run.build(watch, None);
    run.fail(build, &failure(&["no"], &[]));
    let build = run.build(watch, Some("b.md changed"));
    run.skip(build, "no page uses it");

    run.assert_kept(
        "
●        quill watch · waiting for changes
✓   0.1s build · a.md changed
✗   0.0s build · no
○        build · skipped: no page uses it · b.md changed
",
    );

    // Nothing is known to be built.
    let mut run = Run::quill(false, Verbosity::Normal);
    let (_, serve) = run.watch("serve");
    run.up(serve, ADDRESS);
    run.remind();
    run.up(serve, ADDRESS);
    run.up(serve, Some("http://192.168.1.4:8080"));
    run.remind();

    run.assert_kept(
        "
●        quill serve · http://127.0.0.1:8080
●        quill serve · http://127.0.0.1:8080 · http://192.168.1.4:8080
",
    );
}

#[test]
fn what_is_found_by_a_build_is_its_own() {
    let (mut run, group, serve) = serve(false);
    run.kept.clear();
    let build = run.build(serve, Some("a.md changed"));
    let step = run.step(build, "checking");
    run.found(step, Diagnostic::error("broken link"));
    run.ok(step, "");
    run.ok(build, "1 page");
    let build = run.build(serve, Some("b.md changed"));
    run.found(build, Diagnostic::warning("no title"));
    run.ok(build, "");
    run.built(serve, "a.md changed", 100, "1 page");
    run.ok(serve, "");
    run.end_group(group);

    run.assert_kept(
        "
✗  error broken link
✗   0.0s build · 1 page · 1 error · a.md changed
!   warn no title
✓   0.0s build · 1 warning · b.md changed
✓   0.1s build · 1 page · a.md changed
✓  3m20s quill serve · 5 builds
",
    );
}

#[test]
fn groups_come_and_go_next_to_it() {
    let (mut run, _, serve) = serve(true);
    run.kept.clear();
    let build = run.build(serve, Some("a.md changed"));
    let group = run.group("render", 2);
    let a = run.task(group, "a.md");
    run.task(group, "b.md");
    run.ok(a, "");

    run.assert_drawn(
        ROOM,
        "
▸   0.0s serve build
▸   0.0s b.md  render
⠦   0.0s quill render ━━━━━━━━━━────────── 1/2
⠦  3m20s quill serve · http://127.0.0.1:8080 · a.md changed
",
    );

    run.apply(Change::GroupEnded { id: group });
    run.ok(build, "");
    // The names of what is over don't make the column any wider.
    run.group("again", 2);
    assert_eq!(run.renderer.names, "serve".len());

    run.assert_kept(
        "
✓   0.0s a.md  render 1/2
■   0.0s b.md  render · cancelled
■   0.0s quill render · 1 ok · 1 cancelled
✓   0.0s build · a.md changed
",
    );

    // A line isn't held back, since the run goes on.
    let group = run.group("open", 1);
    let task = run.task(group, "open");
    run.ok(task, "");
    run.apply(Change::GroupEnded { id: group });
    run.assert_kept("✓   0.0s quill open\n");
}

#[test]
fn quiet_and_verbose_builds() {
    let mut run = Run::quill(false, Verbosity::Quiet);
    let (group, serve) = run.watch("serve");
    run.built(serve, "a.md changed", 100, "");
    run.up(serve, ADDRESS);
    let build = run.build(serve, None);
    run.fail(build, &failure(&["no"], &[]));
    run.ok(serve, "");
    run.end_group(group);
    run.assert_kept("✗   0.0s build · no\n");

    let mut run = Run::quill(false, Verbosity::Verbose);
    let (_, serve) = run.watch("serve");
    run.built(serve, "a.md changed", 100, "");
    run.assert_kept("✓   0.1s build › rendering\n✓   0.1s build · a.md changed\n");
}

#[test]
fn a_repeated_warning_is_counted() {
    const REFUSED: &str = "proxy: connection refused";

    let (mut run, _, serve) = serve(true);
    run.kept.clear();

    for _ in 0..24 {
        run.warn(serve, REFUSED);
        run.hint(serve, "is the backend running?");
    }

    run.assert_kept("!   warn proxy: connection refused\nHint: is the backend running?\n");

    run.assert_drawn(
        ROOM,
        "
!   warn proxy: connection refused · 24 times
●  3m20s quill serve · http://127.0.0.1:8080 · waiting for changes
",
    );

    run.built(serve, "a.md changed", 100, "");
    run.warn(serve, REFUSED);
    run.warn(serve, "proxy: timed out");

    run.assert_kept(
        "
!   warn proxy: connection refused · 24 times
✓   0.1s build · a.md changed
!   warn proxy: connection refused
!   warn proxy: timed out
",
    );
}

#[test]
fn a_repeated_warning_has_the_same_hints() {
    let mut run = Run::live();

    for _ in 0..3 {
        run.warn_with(None, "refused", &["is it running?", "try again"]);
    }

    // It was just said.
    run.hint(None, "try again");
    run.warn_with(None, "refused", &["is it running?"]);
    run.warn(None, "refused");
    run.warn(None, "refused");
    let lines = run.renderer.finish(run.now);
    run.keep(lines);

    run.assert_kept(
        "
!   warn refused
Hint: is it running?
Hint: try again
!   warn refused · 3 times
!   warn refused
Hint: is it running?
!   warn refused
!   warn refused · 2 times
",
    );
}

#[test]
fn a_repeated_warning_is_told_now_and_then() {
    let mut run = Run::plain();

    // Once each second, which is also how often it is asked for.
    for second in 0..100 {
        run.at(second * 1000);
        let warning = event(Level::Warn, "ship", "timed out", &[("host", "db")]);

        run.apply(Change::Log {
            node: None,
            event: warning,
        });

        run.remind();
    }

    // Nothing new, so there is nothing to tell.
    run.at(1_000_000);
    let lines = run.renderer.finish(run.now);
    run.keep(lines);

    run.assert_kept(
        "
!   warn timed out  host=db
!   warn timed out  host=db · 31 times
!   warn timed out  host=db · 61 times
!   warn timed out  host=db · 100 times
",
    );
}

/// Two steps, where the second one has a group of three tasks.
fn build_images(run: &mut Run, task: NodeId) -> (NodeId, GroupId, [NodeId; 3]) {
    let reading = run.step(task, "reading");
    run.ok(reading, "3 files");
    let building = run.step(task, "building");
    let images = run.group_in(building, "images", 3);
    let [api, web, docs] = ["api", "web", "docs"].map(|name| run.task(images, name));
    let pulling = run.step(api, "pulling");
    run.at(400);
    run.ok(pulling, "");
    run.ok(api, "1 layer");
    let pulling = run.step(web, "pulling");
    run.items(pulling, 1, 3);
    (building, images, [api, web, docs])
}

#[test]
fn a_group_in_a_step_live() {
    let mut run = Run::live();
    let group = run.group("deploy", 1);
    let task = run.task(group, "eu");
    let (building, images, [_, web, docs]) = build_images(&mut run, task);

    run.assert_drawn(
        ROOM,
        "
▸   0.4s building · images 1/3
▸   0.0s building › web › pulling 1/3
▸   0.4s building › docs
⠼   0.4s ship deploy eu
",
    );

    run.fail(web, &failure(&["no such image"], &[]));
    run.ok(docs, "");
    run.activity(building, "linking");

    run.assert_drawn(
        ROOM,
        "
▸   0.4s building · images 3/3 · 1 failed · linking
⠼   0.4s ship deploy eu
",
    );

    run.end_group(images);
    run.ok(building, "9.1 MB");
    run.ok(task, "");
    run.end_group(group);

    run.assert_kept(
        "
✓   0.0s reading · 3 files
✓   0.4s building › api · 1 layer
✗   0.4s building › web · no such image
✓   0.4s building › docs
✓   0.4s building · 9.1 MB · 2 ok · 1 failed
✓   0.4s ship deploy eu
",
    );
}

#[test]
fn a_group_in_one_of_many_tasks() {
    let told = |live, verbosity| {
        let mut run = Run::new(live, verbosity);
        let group = run.group("deploy", 2);
        let eu = run.task(group, "eu");
        let (building, images, [_, web, docs]) = build_images(&mut run, eu);
        run.output(docs, "printed\n");
        run.fail(web, &failure(&["no such image"], &[]));
        run.ok(docs, "");
        run.end_group(images);
        run.ok(building, "");
        run.ok(eu, "");
        run.kept.join("\n")
    };

    assert_lines(
        &[told(true, Verbosity::Normal)],
        "
✗   0.4s eu building › web · no such image
✓   0.4s eu deploy 1/2
",
    );

    assert_lines(
        &[told(false, Verbosity::Normal)],
        "
✓   0.0s eu reading · 3 files
✓   0.4s eu building › api › pulling
✓   0.4s eu building › api · 1 layer
✗   0.4s eu building › web · no such image
✓   0.4s eu building › docs
✓   0.4s eu building · 2 ok · 1 failed
✓   0.4s eu deploy 1/2
",
    );

    // What several programs print is in one piece for each.
    assert_lines(
        &[told(true, Verbosity::Verbose)],
        "
✓   0.0s eu reading · 3 files
✓   0.4s eu building › api › pulling
✓   0.4s eu building › api · 1 layer
✗   0.4s eu building › web · no such image
✓   0.4s eu building › docs
printed
✓   0.4s eu building · 2 ok · 1 failed
✓   0.4s eu deploy 1/2
",
    );
}

#[test]
fn a_group_right_in_the_only_task() {
    let mut run = Run::new(true, Verbosity::Verbose);
    let group = run.group("build", 1);
    let task = run.task(group, "build");
    let build = run.group_in(task, "build", 2);
    let api = run.task(build, "api");
    run.output(api, "printed\n");
    run.assert_kept("");

    run.assert_drawn(
        ROOM,
        "
▸   0.0s api
⠋   0.0s ship build 0/2
",
    );

    run.ok(api, "");
    run.end_group(build);
    // This is as good as a step.
    let one = run.group_in(task, "one", 1);
    let only = run.task(one, "only");
    run.assert_drawn(ROOM, "▸   0.0s only\n⠋   0.0s ship build\n");
    run.output(only, "as it arrives\n");
    run.assert_kept("✓   0.0s api\nprinted\nas it arrives\n");
    run.ok(only, "");
    run.end_group(one);
    run.ok(task, "");
    run.end_group(group);
    run.assert_kept("✓   0.0s only\n✓   0.0s ship build · 2 ok · 1 not started\n");
}

#[test]
fn groups_in_groups() {
    let mut run = Run::live();
    let group = run.group("deploy", 1);
    let task = run.task(group, "eu");
    let (_, _, [_, web, _]) = build_images(&mut run, task);
    let layers = run.group_in(web, "layers", None);
    let base = run.task(layers, "base");
    run.task(layers, "app");
    run.kept.clear();

    run.assert_drawn(
        ROOM,
        "
▸   0.4s building · images 1/3
▸   0.4s building › web · layers 0
▸   0.0s building › web › pulling 1/3
▸   0.0s building › web › base
▸   0.0s building › web › app
▸   0.4s building › docs
⠼   0.4s ship deploy eu
",
    );

    // It is a part of one of many tasks, and only those leave a line.
    run.ok(base, "");
    run.assert_kept("");
    run.end(task, Outcome::Cancelled);
    run.end_group(group);
    run.assert_kept("■   0.4s ship deploy eu · cancelled in building › docs\n");
}

#[test]
fn what_is_told_in_a_group_in_a_step() {
    let mut run = Run::plain();
    let group = run.group("deploy", 1);
    let task = run.task(group, "eu");
    let (building, _, [_, web, _]) = build_images(&mut run, task);
    run.kept.clear();
    let pushing = run.step(web, "pushing");

    run.apply(Change::Log {
        node: Some(pushing),
        event: event(Level::Info, "ship", "cached", &[]),
    });

    run.warn(web, "answered slowly");
    run.warn(building, "low on space");
    run.found(web, unknown_key());

    run.assert_kept(
        "
    info building › web: cached
!   warn building › web: answered slowly
!   warn low on space
✗  error building › web: unknown key `tiemout` (unknown-key)
      at services/web.toml:14:1
Hint: did you mean `timeout`?
",
    );

    run.at(30_400);
    let lines = run.renderer.remind(run.now);
    run.keep(lines);

    run.assert_kept(
        "
▸  30.4s building · images 1/3
▸  30.0s building › web › pulling 1/3
▸  30.0s building › web › pushing
▸  30.4s building › docs
",
    );
}

#[test]
fn a_group_in_a_build() {
    let (mut run, _, serve) = serve(false);
    run.kept.clear();
    let build = run.build(serve, Some("a.md changed"));
    let pages = run.group_in(build, "pages", 2);
    let a = run.task(pages, "a.md");
    let b = run.task(pages, "b.md");
    run.wait(200);
    run.ok(a, "");
    run.ok(b, "");
    run.end_group(pages);
    run.ok(build, "");
    run.assert_kept("✓   0.2s build · 2 ok · a.md changed\n");

    let build = run.build(serve, Some("b.md changed"));
    let pages = run.group_in(build, "pages", 2);
    let a = run.task(pages, "a.md");
    let b = run.task(pages, "b.md");
    run.ok(a, "");
    run.fail(b, &no_theme());
    run.end_group(pages);
    run.fail(build, &failure(&["`b.md` failed"], &[]));
    let kept = std::mem::take(&mut run.kept);
    let failed = kept.iter().filter(|line| line.starts_with('✗'));
    assert_eq!(failed.count(), 2, "{kept:?}");
    assert!(!kept.iter().any(|line| line.contains("a.md")), "{kept:?}");
}

/// An error from Sass, which shows where it is after its message.
const SASS_ERROR: &str = "\
no package named nope ships styles (none in this build does)
  ╷
1 │ @use \"pkg:nope\";
  │ ^^^^^^^^^^^^^^^
  ╵
  bad.scss 1:1  root stylesheet
";

const SASS_WARNING: &str = "careful\r\n    app.scss 1:1  root stylesheet\r\n\r\n";

#[test]
fn lines_after_the_first_of_an_error_are_kept() {
    let mut run = Run::plain();
    let group = run.group("build", 1);
    let site = run.task(group, "site");
    let compiling = run.step(site, "compiling bad.scss");
    run.fail(compiling, &failure(&[SASS_ERROR], &[]));
    run.fail(site, &failure(&[SASS_ERROR], &[]));
    run.end_group(group);

    run.assert_kept(
        "
✗   0.0s compiling bad.scss · no package named nope ships styles (none in this build does)
           ╷
         1 │ @use \"pkg:nope\";
           │ ^^^^^^^^^^^^^^^
           ╵
           bad.scss 1:1  root stylesheet
✗   0.0s ship build site · failed
",
    );

    let told = run
        .renderer
        .error(&failure(&["cannot build", SASS_ERROR], &[]));
    run.keep(told);
    run.assert_kept("✗  error cannot build\n");

    let told = run.renderer.error(&failure(&[SASS_ERROR, "gone"], &["h"]));
    run.keep(told);

    run.assert_kept(
        "
✗  error no package named nope ships styles (none in this build does)
           ╷
         1 │ @use \"pkg:nope\";
           │ ^^^^^^^^^^^^^^^
           ╵
           bad.scss 1:1  root stylesheet
   cause gone
Hint: h
",
    );
}

#[test]
fn lines_after_the_first_of_a_cause_are_kept() {
    let mut run = Run::plain();
    let group = run.group("build", 2);
    let site = run.task(group, "site");
    let compiling = run.step(site, "compiling");
    let failure = failure(&["cannot compile bad.scss", SASS_ERROR], &[]);
    run.fail(compiling, &failure);
    run.fail(site, &failure);
    run.end_group(group);

    run.assert_kept(
        "
✗   0.0s site compiling · cannot compile bad.scss
   cause site no package named nope ships styles (none in this build does)
                ╷
              1 │ @use \"pkg:nope\";
                │ ^^^^^^^^^^^^^^^
                ╵
                bad.scss 1:1  root stylesheet
✗   0.0s site build 1/2 · failed
✗  error site cannot compile bad.scss: no package named nope ships styles (none in this build does)
                ╷
              1 │ @use \"pkg:nope\";
                │ ^^^^^^^^^^^^^^^
                ╵
                bad.scss 1:1  root stylesheet
✗   0.0s ship build · 1 failed · 1 not started
",
    );
}

#[test]
fn lines_after_the_first_of_a_warning_are_kept() {
    let mut run = Run::live();
    let group = run.group("build", 1);
    let site = run.task(group, "site");
    let step = run.step(site, "compiling");

    for _ in 0..3 {
        run.warn_with(step, SASS_WARNING, &["fix it"]);
    }

    run.warn(step, "careful");
    run.ok(step, "");

    run.assert_kept(
        "
!   warn careful
             app.scss 1:1  root stylesheet
Hint: fix it
!   warn careful · 3 times
!   warn careful
",
    );
}

/// One task which builds with a program, and looks up what it builds.
fn build_web(mut run: Run) -> Run {
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    let building = run.step(web, "building");
    let head = run.program(building, &["git", "rev-parse", "HEAD"], Importance::Lookup);
    run.printed(head, "5f2a91c0\n");
    run.at(100);
    run.exit(head, Exit::Code(0));
    let cargo = run.program(
        building,
        &["cargo", "build", "--release"],
        Importance::Ordinary,
    );
    run.printed(cargo, "   Compiling web v0.1.0\n    Finished ");
    run.printed(cargo, "`release`\n");
    run.at(1900);
    run.exit(cargo, Exit::Code(0));
    run.at(2000);
    run.ok(building, "");
    run.ok(web, "");
    run.end_group(group);
    run
}

#[test]
fn programs_are_shown_with_verbose() {
    build_web(Run::new(false, Verbosity::Verbose)).assert_kept(
        "
     run building › cargo build --release
   Compiling web v0.1.0
    Finished `release`
✓   1.8s building › cargo build --release
✓   2.0s building
✓   2.0s ship deploy web
",
    );
}

#[test]
fn lookups_are_shown_with_debug() {
    build_web(Run::new(false, Verbosity::Debug)).assert_kept(
        "
     run building › git rev-parse HEAD
5f2a91c0
✓   0.1s building › git rev-parse HEAD
     run building › cargo build --release
   Compiling web v0.1.0
    Finished `release`
✓   1.8s building › cargo build --release
✓   2.0s building
✓   2.0s ship deploy web
",
    );
}

#[test]
fn programs_are_not_shown_otherwise() {
    build_web(Run::plain()).assert_kept(
        "
✓   2.0s building
✓   2.0s ship deploy web
",
    );

    build_web(Run::new(false, Verbosity::Quiet)).assert_kept("");
}

#[test]
fn programs_can_be_shown_always() {
    for (verbosity, expected) in [
        (
            Verbosity::Normal,
            "
     run cargo run -- 'a b'
✗   0.4s cargo run -- 'a b' · exit code 2
✓   0.5s ship run
",
        ),
        (Verbosity::Quiet, ""),
    ] {
        let mut run = Run::new(false, verbosity);
        let group = run.group("run", 1);
        let task = run.task(group, "run");
        let cargo = run.program(task, &["cargo", "run", "--", "a b"], Importance::Wanted);
        run.printed(cargo, "usage: app\n");
        run.at(400);
        run.exit(cargo, Exit::Code(2));
        run.at(500);
        run.ok(task, "");
        run.end_group(group);
        run.assert_kept(expected);
    }
}

#[test]
fn how_programs_ended() {
    let mut run = Run::new(false, Verbosity::Verbose);
    let group = run.group("restart", 1);
    let task = run.task(group, "restart");
    let one = run.program_on(
        task,
        &["systemctl", "restart", "web"],
        Some("moore"),
        Importance::Ordinary,
    );
    let two = run.program(task, &["sleep", "9"], Importance::Ordinary);
    run.at(300);
    run.exit(one, Exit::Signal(9));
    run.exit(two, Exit::Unknown);
    let three = run.program(task, &["sleep", "1"], Importance::Ordinary);
    run.at(400);
    run.ok(task, "");
    // NB: It was already cancelled.
    run.exit(three, Exit::Code(0));
    run.end_group(group);

    run.assert_kept(
        "
     run systemctl restart web on moore
     run sleep 9
✗   0.3s systemctl restart web on moore · signal 9
    0.3s sleep 9 · exit unknown
     run sleep 1
■   0.1s sleep 1 · cancelled
✓   0.4s ship restart
",
    );
}

#[test]
fn output_of_programs_is_shown_if_a_step_fails() {
    let mut run = Run::plain();
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let web = run.task(group, "web");
    let building = run.step(api, "building");
    let compiling = run.step(building, "compiling");
    let quiet = run.program(compiling, &["cargo", "fetch"], Importance::Ordinary);
    run.exit(quiet, Exit::Code(0));
    let head = run.program(building, &["git", "rev-parse", "HEAD"], Importance::Lookup);
    run.printed(head, "5f2a91c0\n");
    run.exit(head, Exit::Code(0));
    let cargo = run.program(
        compiling,
        &["cargo", "build", "--release"],
        Importance::Ordinary,
    );
    run.printed(cargo, COMPILER);
    run.at(1800);
    run.exit(cargo, Exit::Code(101));
    run.fail(compiling, &cannot_compile());

    run.assert_kept(
        "
✗   1.8s api building › compiling · cannot compile `api`
   cause api `cargo build --release` exited with 101
     run api cargo build --release · exit code 101
error[E0432]: unresolved import `crate::queue::Retry`
 --> api/src/jobs.rs:4:5
  |
4 | use crate::queue::Retry;
  |     ^^^^^^^^^^^^^^^^^^^ no `Retry` in `queue`

error: could not compile `api` (lib) due to 1 previous error
Hint: run `ship build api` to build it without deploying
",
    );

    // What a step which was cancelled printed is told with what it is a part of.
    let packing = run.step(web, "packing");
    let tar = run.program(packing, &["tar", "-c", "dist"], Importance::Ordinary);
    run.printed(tar, "tar: dist: Cannot stat\n");
    run.at(2000);
    run.fail(web, &failure(&["cannot pack `web`"], &[]));

    run.assert_kept(
        "
✗   2.0s web deploy 1/2 · cannot pack `web`
     run web packing › tar -c dist · cancelled
tar: dist: Cannot stat
",
    );
}

#[test]
fn verbose_output_of_programs_is_not_told_twice() {
    let mut run = Run::new(false, Verbosity::Verbose);
    let group = run.group("deploy", 2);
    let api = run.task(group, "api");
    let cargo = run.program(api, &["cargo", "build"], Importance::Ordinary);
    run.printed(cargo, "error: could not compile\n");
    run.at(1000);
    run.exit(cargo, Exit::Code(101));
    run.fail(api, &failure(&["cannot compile `api`"], &[]));

    run.assert_kept(
        "
     run api cargo build
✗   1.0s api cargo build · exit code 101
error: could not compile
✗   1.0s api deploy 1/2 · cannot compile `api`
",
    );
}

#[test]
fn a_program_which_is_shown_is_what_a_step_is_on() {
    let mut run = Run::live();
    let group = run.group("deploy", 1);
    let web = run.task(group, "web");
    let building = run.step(web, "building");
    let _head = run.program(building, &["git", "rev-parse", "HEAD"], Importance::Lookup);
    run.at(1200);
    run.assert_drawn(ROOM, "▸   1.2s building\n⠹   1.2s ship deploy web\n");

    let _cargo = run.program(building, &["cargo", "build"], Importance::Wanted);
    run.at(1300);

    run.assert_drawn(
        ROOM,
        "
▸   1.3s building · cargo build
⠸   1.3s ship deploy web
",
    );
}

#[test]
fn programs_outside_of_any_task() {
    let mut run = Run::new(false, Verbosity::Verbose);
    let git = run.program(None, &["git", "fetch"], Importance::Ordinary);
    run.printed(git, "From github.com:udoprog/fanfare\n");
    run.at(700);
    run.exit(git, Exit::Code(0));

    run.assert_kept(
        "
     run git fetch
From github.com:udoprog/fanfare
✓   0.7s git fetch
",
    );
}
