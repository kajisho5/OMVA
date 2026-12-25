use super::*;
use crate::test_files::Random;
use std::cell::{Cell, RefCell};

fn plan(sections: u32, lease: u64) -> Plan {
    let section = |n: u32| Section { frames: n as u64 * 80_000..(n as u64 + 1) * 80_000, in_sound: n % 3 == 1 };
    Plan {
        input: "a movie.mp4".to_string(),
        rate: 8000,
        channels: 1,
        start: 21_333,
        lease,
        language: "jpn".to_string(),
        has_pictures: sections % 2 == 0,
        sections: (0..sections).map(section).collect(),
        spans: vec![0..100, 5000..80_000 * sections as u64],
    }
}

/// A folder in memory, with a clock that the test moves on.
#[derive(Default)]
struct Memory {
    clock: Cell<u64>,
    claims: RefCell<Vec<(Claim, u64)>>,
    others: RefCell<[Vec<(Claim, String)>; 3]>,
}

impl Store for Memory {
    fn names(&self) -> R<Names> {
        let of = |number: usize| self.others.borrow()[number].iter().map(|file| file.0).collect();
        let claims = self.claims.borrow().iter().map(|&(claim, made)| (claim, self.clock.get() - made)).collect();
        Ok(Names { claims, given_up: of(0), reopened: of(1), results: of(2) })
    }

    fn add(&self, folder: usize, name: Claim, content: &str) -> R<bool> {
        let mut claims = self.claims.borrow_mut();
        let is_new = match folder {
            0 => claims.iter().all(|claim| claim.0 != name),
            _ => self.others.borrow()[folder - 1].iter().all(|file| file.0 != name),
        };
        match folder {
            _ if !is_new => {}
            0 => claims.push((name, self.clock.get())),
            _ => self.others.borrow_mut()[folder - 1].push((name, content.to_string())),
        }
        Ok(is_new)
    }
}

/// What an agent does next. It has looked at the folder, or works on a claim until a time.
#[derive(Clone)]
enum Agent {
    Idle,
    Looked(Names, bool),
    Works(Claim, u64),
    Gone,
}

/// Agents that are slow, give up, stop for good or begin again, in any order. What each of
/// them has seen of the folder can be out of date when it acts.
#[test]
fn agents_never_get_in_each_others_way() {
    let mut random = Random(3);
    let (mut finished, mut late, mut set_aside, mut reopened) = (0, 0, 0, 0);
    for round in 0..3000 {
        let plan = plan(1 + random.below(6) as u32, 20 + random.below(30));
        let store = Memory::default();
        let mut agents = vec![Agent::Idle; 1 + random.below(5) as usize];
        let sections = plan.sections.len();
        let now = |store: &Memory| histories(&store.names().unwrap(), sections, plan.lease);
        let mut accepted: Vec<Claim> = Vec::new();
        for _ in 0..4000 {
            store.clock.set(store.clock.get() + random.below(3));
            let number = random.below(agents.len() as u64) as usize;
            let before = now(&store);
            agents[number] = match agents[number].clone() {
                Agent::Idle => Agent::Looked(store.names().unwrap(), random.below(4) == 0),
                Agent::Looked(names, second) => {
                    let seen = histories(&names, sections, plan.lease);
                    match choose(&seen, second) {
                        None => Agent::Idle,
                        Some((history, is_second)) => {
                            let claim = Claim { section: history.section, number: history.last + 1 };
                            let state = &before[claim.section as usize - 1];
                            if store.add(0, claim, "worker x\n").unwrap() {
                                // Nobody else has it, unless this agent asked for that.
                                assert!(is_second || state.in_work.is_empty(), "round {round}: {claim} of {state:?}");
                                assert!(is_second || state.state != State::SetAside, "round {round}: {claim} of {state:?}");
                                let time = random.below(plan.lease * 3 / 2);
                                Agent::Works(claim, store.clock.get() + time)
                            } else {
                                Agent::Idle
                            }
                        }
                    }
                }
                Agent::Works(claim, until) if store.clock.get() >= until => match random.below(12) {
                    0 => Agent::Gone,
                    1 | 2 => {
                        give_up(&store, claim, "too loud").unwrap();
                        Agent::Idle
                    }
                    _ => {
                        let received = finish(&store, claim, "text").unwrap();
                        let state = &before[claim.section as usize - 1];
                        // The first one counts, and only that.
                        let expected = match state.state {
                            _ if state.void >= claim.number => Received::Void,
                            State::Done => Received::TooLate(Claim { number: state.void, ..claim }),
                            _ => Received::Accepted,
                        };
                        assert_eq!(received, expected, "round {round}: {claim} of {state:?}");
                        match received {
                            Received::Accepted => accepted.push(claim),
                            _ => late += 1,
                        }
                        Agent::Idle
                    }
                },
                Agent::Gone if random.below(20) == 0 => Agent::Idle,
                other => other,
            };
            let after = now(&store);
            for (before, after) in before.iter().zip(&after) {
                assert!(before.state != State::Done || after.state == State::Done, "round {round}: {after:?} was done");
            }
            if after.iter().all(|history| history.state == State::Done) {
                if random.below(3) > 0 {
                    break;
                }
                let section = 1 + random.below(sections as u64) as u32;
                reopen(&store, &plan, section, "again", true).unwrap();
                assert_eq!(now(&store)[section as usize - 1].state, State::Free);
                reopened += 1;
            } else if let Some(history) = after.iter().find(|history| history.state == State::SetAside) {
                set_aside += 1;
                reopen(&store, &plan, history.section, "try with other words", false).unwrap();
            }
        }
        // Everything is done in the end, whoever has stopped.
        assert!(now(&store).iter().all(|history| history.state == State::Done), "round {round}: {:?}", now(&store));
        // One accepted result for each time that a section was opened.
        let results = store.others.borrow()[2].len();
        assert_eq!(results, accepted.len(), "round {round}");
        finished += 1;
    }
    assert_eq!(finished, 3000);
    assert!(late.min(set_aside).min(reopened) > 200, "{late} {set_aside} {reopened}");
}

#[test]
fn what_is_taken_next() {
    let plan = plan(3, 100);
    let store = Memory::default();
    let take = |second| take(&store, &plan, "anna", second).unwrap().map(|(claim, is_second)| (claim.to_string(), is_second));
    let state = |section: usize| histories(&store.names().unwrap(), 3, 100)[section - 1].state;
    let taken = |claim: &str, is_second| Some((claim.to_string(), is_second));
    let claim = |text: &str| Claim::parse(text).unwrap();
    assert_eq!([take(false), take(false)], [taken("1.1", false), taken("2.1", false)]);
    store.clock.set(10);
    give_up(&store, claim("1.1"), "cannot be understood").unwrap();
    // The one that nobody has tried comes first.
    assert_eq!([take(false), take(false), take(false)], [taken("3.1", false), taken("1.2", false), None]);
    assert_eq!([state(1), state(2), state(3)], [State::InWork(100), State::InWork(90), State::InWork(100)]);
    // The oldest one, then the one that fewer agents have.
    assert_eq!([take(true), take(true)], [taken("2.2", true), taken("1.3", true)]);

    // The time of all of them ends. Section 1 has been tried often enough.
    store.clock.set(110);
    assert_eq!([state(1), state(2), state(3)], [State::SetAside, State::Free, State::Free]);
    assert_eq!([take(false), take(false), take(false)], [taken("3.2", false), taken("2.3", false), None]);
    // A result counts even if it comes late, but only the first one.
    assert_eq!(finish(&store, claim("2.1"), "a").unwrap(), Received::Accepted);
    assert_eq!(finish(&store, claim("2.3"), "b").unwrap(), Received::TooLate(claim("2.0")));
    assert_eq!(state(2), State::Done);

    assert_eq!(reopen(&store, &plan, 1, "with other words", false).unwrap(), None);
    assert_eq!(reopen(&store, &plan, 2, "the names are wrong", false).err().unwrap().code, "invalid_request");
    assert_eq!(reopen(&store, &plan, 2, "the names are wrong", true).unwrap(), Claim::parse("2.0"));
    assert_eq!([state(1), state(2)], [State::Free, State::Free]);
    assert_eq!(finish(&store, claim("2.2"), "c").unwrap(), Received::Void);
    assert_eq!([take(false), take(false)], [taken("1.4", false), taken("2.4", false)]);
    assert_eq!(finish(&store, claim("2.4"), "d").unwrap(), Received::Accepted);

    let code = |result: R<()>| result.unwrap_err().code;
    assert_eq!(code(reopen(&store, &plan, 3, "", true).map(|_| ())), "invalid_request");
    assert_eq!(code(reopen(&store, &plan, 4, "", true).map(|_| ())), "invalid_range");
    assert_eq!(code(give_up(&store, claim("3.9"), "")), "unknown_claim");
    assert_eq!(code(finish(&store, claim("3.9"), "").map(|_| ())), "unknown_claim");
}

/// Does something between the look of an agent and the file that it adds.
struct Racing<'a>(&'a Memory, RefCell<Vec<Box<dyn Fn(&Memory) + 'a>>>);

impl Store for Racing<'_> {
    fn names(&self) -> R<Names> {
        self.0.names()
    }

    fn add(&self, folder: usize, name: Claim, content: &str) -> R<bool> {
        if let Some(action) = self.1.borrow_mut().pop() {
            action(self.0);
        }
        self.0.add(folder, name, content)
    }
}

/// Others are faster between two steps of an agent.
#[test]
fn what_happens_between_two_steps() {
    let plan = plan(2, 100);
    let store = Memory::default();
    let claim = |text: &str| Claim::parse(text).unwrap();
    assert_eq!(take(&store, &plan, "a", false).unwrap(), Some((claim("1.1"), false)));
    store.clock.set(50);
    assert_eq!(take(&store, &plan, "b", false).unwrap(), Some((claim("2.1"), false)));
    store.clock.set(100);
    // The time of the first one is over, but its result comes just before the new claim.
    let race = Racing(&store, RefCell::new(vec![Box::new(|store| assert_eq!(finish(store, claim("1.1"), "a").unwrap(), Received::Accepted))]));
    assert_eq!(take(&race, &plan, "c", false).unwrap(), None);
    // Another one takes the same claim first.
    store.clock.set(200);
    let race = Racing(&store, RefCell::new(vec![Box::new(|store| assert!(store.add(0, claim("2.2"), "").unwrap()))]));
    assert_eq!(take(&race, &plan, "c", false).unwrap(), None);
    // The section is reopened while its result comes.
    let race = Racing(&store, RefCell::new(vec![Box::new(|store| assert!(store.add(2, claim("2.2"), "again").unwrap()))]));
    assert_eq!(finish(&race, claim("2.2"), "c").unwrap(), Received::Void);
    assert_eq!(histories(&store.names().unwrap(), 2, 100)[1].state, State::Free);
    // The result comes while the section, which is set aside, is reopened.
    for number in 3..=5 {
        store.clock.set(100 * number + 100);
        assert_eq!(take(&store, &plan, "d", false).unwrap(), Some((Claim { section: 2, number: number as u32 }, false)));
    }
    store.clock.set(1000);
    let race = Racing(&store, RefCell::new(vec![Box::new(|store| assert_eq!(finish(store, claim("2.5"), "d").unwrap(), Received::Accepted))]));
    assert_eq!(reopen(&race, &plan, 2, "again", false).unwrap(), Some(claim("2.2")));
}

/// Files that someone has deleted or added.
#[test]
fn a_damaged_folder_keeps_nobody_busy() {
    let plan = plan(1, 100);
    let claim = |section, number| Claim { section, number };
    let store = Memory::default();
    store.add(2, claim(1, 3), "again").unwrap();
    assert_eq!(take(&store, &plan, "a", false).unwrap(), Some((claim(1, 4), false)));
    store.add(2, claim(1, NUMBERS), "again").unwrap();
    assert_eq!(take(&store, &plan, "a", false).err().unwrap().code, "invalid_job");
    assert_eq!(Claim::parse("1.1000000"), Some(claim(1, NUMBERS)));
    assert_eq!(Claim::parse("1.1000001"), None);
}

#[test]
fn a_claim_has_one_name() {
    assert_eq!(Claim::parse("12.3"), Some(Claim { section: 12, number: 3 }));
    for text in ["", "1", "1.", ".1", "01.1", "1.01", "+1.1", "1.1.1", "1.1.77.part", "a.b", "1.99999999999"] {
        assert_eq!(Claim::parse(text), None, "{text}");
    }
}

/// Many threads work on a job in a real folder. Each section goes to one of them.
#[test]
fn a_folder_gives_each_section_once() {
    let folder = std::env::temp_dir().join(format!("omva-job-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let store = Folder(folder.to_string_lossy().into_owned());
    store.prepare().unwrap();
    let plan = plan(40, 1000);
    assert_eq!(store.open().unwrap_err().code, "invalid_job");
    assert!(store.write("job.txt", &plan.text()).unwrap());
    assert_eq!(store.open().unwrap(), plan);

    let work = |name: usize| {
        let mut mine = Vec::new();
        while let Some((claim, is_second)) = take(&store, &plan, &format!("agent {name}"), false).unwrap() {
            assert!(!is_second);
            assert_eq!(finish(&store, claim, &format!("by {name}")).unwrap(), Received::Accepted);
            mine.push(claim);
        }
        mine
    };
    let mut all: Vec<Claim> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8).map(|name| scope.spawn(move || work(name))).collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
    });
    all.sort();
    assert_eq!(all, (1..=40).map(|section| Claim { section, number: 1 }).collect::<Vec<_>>());
    assert!(store.worker(all[0]).unwrap().starts_with("agent "));
    let names = store.names().unwrap();
    assert_eq!([names.claims.len(), names.results.len()], [40, 40]);

    // The age of a claim is that of its file.
    let old = std::fs::File::options().write(true).open(store.path("claims/7.1")).unwrap();
    old.set_modified(SystemTime::now() - std::time::Duration::from_secs(500)).unwrap();
    let age = store.names().unwrap().claims.iter().find(|claim| claim.0.to_string() == "7.1").unwrap().1;
    assert!((499..510).contains(&age), "{age}");

    reopen(&store, &plan, 7, "一度目の理由", true).unwrap();
    assert_eq!(store.reason(&store.names().unwrap(), 7).unwrap().as_deref(), Some("一度目の理由"));
    let (claim, _) = take(&store, &plan, "x", false).unwrap().unwrap();
    give_up(&store, claim, "二度目の理由").unwrap();
    assert_eq!(store.reason(&store.names().unwrap(), 7).unwrap().as_deref(), Some("二度目の理由"));
    assert_eq!(store.reason(&store.names().unwrap(), 8).unwrap(), None);

    // A file that was changed or cut off is noticed.
    let whole = std::fs::read(store.path("job.txt")).unwrap();
    for damaged in [&whole[..whole.len() - 1], &whole[..20], &[]] {
        std::fs::write(store.path("job.txt"), damaged).unwrap();
        assert_eq!(store.open().unwrap_err().code, "invalid_job");
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn times_count_from_the_beginning_of_the_movie() {
    let plan = Plan { rate: 44_100, start: 21_333, ..plan(1, 1) };
    assert_eq!([plan.time_of(0), plan.time_of(44_100), plan.time_of(44_100 * 7200 + 22)], [21, 1021, 7_200_022]);
}
