//! Property tests of transactions: sequences of them, applied to the document and to a model of
//! it that copies every entity for each version, the simplest code that could be right.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use proptest::collection::{btree_map, vec};
use proptest::prelude::*;
use proptest::sample::{Index, select};

use crate::{
    Applied, Change, Data, Document, Edit, Entity, EntityId, Handle, Material, Operation, Refusal,
    Replay, Snapshot, Transaction, Transform, Version,
};

/// The document as the model has it.
#[derive(Debug, Clone)]
struct Model {
    version: u64,
    next: u64,
    entities: BTreeMap<EntityId, Entity>,
}

impl Model {
    fn new() -> Model {
        Model {
            version: 0,
            next: 1,
            entities: BTreeMap::new(),
        }
    }

    /// The model after `transaction`, worked on a copy of the whole; or why it's refused.
    fn after(&self, transaction: &Transaction) -> Result<Model, Refusal> {
        if transaction.edits.is_empty() {
            return Err(Refusal::Empty);
        }
        let mut model = self.clone();
        model.version += 1;
        for (edit, change) in transaction.edits.iter().enumerate() {
            let numbers: Vec<f64> = match change {
                Edit::Add {
                    transform,
                    material,
                    ..
                } => numbers(Some(transform), Some(material)),
                Edit::SetTransform { transform, .. } => numbers(Some(transform), None),
                Edit::SetMaterial { material, .. } => numbers(None, Some(material)),
                Edit::Remove { .. } | Edit::SetData { .. } => vec![],
            };
            if numbers.iter().any(|n| n.is_nan() || n.is_infinite()) {
                return Err(Refusal::NotFinite { edit });
            }
            let missing = |id| Refusal::NoSuchEntity { edit, id };
            match change {
                Edit::Add {
                    kind,
                    transform,
                    material,
                    data,
                } => {
                    let id = EntityId::new(model.next).unwrap();
                    model.next += 1;
                    let entity = Entity {
                        id,
                        kind: kind.clone(),
                        transform: *transform,
                        material: material.clone(),
                        data: data.clone(),
                    };
                    model.entities.insert(id, entity);
                }
                Edit::Remove { id } => {
                    model.entities.remove(id).ok_or_else(|| missing(*id))?;
                }
                Edit::SetTransform { id, transform } => {
                    model
                        .entities
                        .get_mut(id)
                        .ok_or_else(|| missing(*id))?
                        .transform = *transform;
                }
                Edit::SetMaterial { id, material } => {
                    let entity = model.entities.get_mut(id).ok_or_else(|| missing(*id))?;
                    entity.material = material.clone();
                }
                Edit::SetData { id, data } => {
                    model.entities.get_mut(id).ok_or_else(|| missing(*id))?.data = data.clone();
                }
            }
        }
        Ok(model)
    }
}

/// The numbers of a transform and a material.
fn numbers(transform: Option<&Transform>, material: Option<&Material>) -> Vec<f64> {
    let mut numbers: Vec<f64> = transform.map_or(vec![], |t| t.to_vec());
    if let Some(material) = material {
        numbers.extend(material.color);
        numbers.push(material.opacity);
    }
    numbers
}

/// An entity that a generated edit names, once it's known what the document has.
#[derive(Debug, Clone)]
enum Target {
    /// One of the entities it has then, or the next id if it has none, which an earlier edit
    /// of the same transaction may add.
    Has(Index),
    /// An id that it has never given.
    Hasnt(u64),
}

/// An edit as generated: like an [`Edit`], with a [`Target`] for its entity.
#[derive(Debug, Clone)]
enum Planned {
    Add(String, Transform, Material, Data),
    Remove(Target),
    SetTransform(Target, Transform),
    SetMaterial(Target, Material),
    SetData(Target, Data),
}

/// A transaction as generated.
#[derive(Debug, Clone)]
struct Plan {
    session: &'static str,
    command: u32,
    edits: Vec<Planned>,
}

impl Plan {
    /// The transaction it is for the document as `model` has it.
    fn transaction(&self, model: &Model) -> Transaction {
        let ids: Vec<EntityId> = model.entities.keys().copied().collect();
        let id = |target: &Target| match target {
            Target::Has(index) if !ids.is_empty() => ids[index.index(ids.len())],
            Target::Has(_) => EntityId::new(model.next).unwrap(),
            Target::Hasnt(n) => EntityId::new(model.next + 100 + n).unwrap(),
        };
        let edits = self.edits.iter().map(|planned| match planned {
            Planned::Add(kind, transform, material, data) => Edit::Add {
                kind: kind.clone(),
                transform: *transform,
                material: material.clone(),
                data: data.clone(),
            },
            Planned::Remove(target) => Edit::Remove { id: id(target) },
            Planned::SetTransform(target, transform) => Edit::SetTransform {
                id: id(target),
                transform: *transform,
            },
            Planned::SetMaterial(target, material) => Edit::SetMaterial {
                id: id(target),
                material: material.clone(),
            },
            Planned::SetData(target, data) => Edit::SetData {
                id: id(target),
                data: data.clone(),
            },
        });
        Transaction {
            session: self.session.into(),
            command: format!("c{}", self.command),
            base: Version::new(model.version).unwrap(),
            edits: edits.collect(),
            job: None,
        }
    }
}

/// One transaction of a run: the snapshot before it, and the document's answer and the model's.
struct Step {
    before: Arc<Snapshot>,
    transaction: Transaction,
    answer: Result<(Arc<Snapshot>, Change), Refusal>,
    expected: Result<Model, Refusal>,
}

/// Applies `plans` in order to the document and to the model.
fn run(plans: &[Plan]) -> Vec<Step> {
    let mut snapshot = Arc::new(Snapshot::empty());
    let mut model = Model::new();
    let mut steps = vec![];
    for plan in plans {
        let transaction = plan.transaction(&model);
        let answer = snapshot.after(&transaction);
        let answer = answer.map(|(next, change)| (Arc::new(next), change));
        let expected = model.after(&transaction);
        let before = Arc::clone(&snapshot);
        if let Ok((next, _)) = &answer {
            snapshot = Arc::clone(next);
        }
        if let Ok(next) = &expected {
            model = next.clone();
        }
        steps.push(Step {
            before,
            transaction,
            answer,
            expected,
        });
    }
    steps
}

/// The entities of a snapshot, as values.
fn entities(snapshot: &Snapshot) -> BTreeMap<EntityId, Entity> {
    let entities = snapshot.entities().map(|e| (e.id, (**e).clone()));
    entities.collect()
}

/// What a client does with a change: its operations, in order, on the entities it has.
fn replay(mut entities: BTreeMap<EntityId, Entity>, change: &Change) -> BTreeMap<EntityId, Entity> {
    for operation in &change.operations {
        match operation {
            Operation::EntityAdded { entity } => {
                let earlier = entities.insert(entity.id, entity.clone());
                assert!(earlier.is_none(), "{} was given before", entity.id);
            }
            Operation::EntityRemoved { id } => {
                entities.remove(id).expect("an entity the client has");
            }
            Operation::TransformChanged { id, transform } => {
                has(&mut entities, id).transform = *transform;
            }
            Operation::MaterialChanged { id, material } => {
                has(&mut entities, id).material = material.clone();
            }
            Operation::DataChanged { id, data } => has(&mut entities, id).data = data.clone(),
        }
    }
    entities
}

/// The entity `id` of a client's `entities`, which a change names: one the client has.
fn has<'a>(entities: &'a mut BTreeMap<EntityId, Entity>, id: &EntityId) -> &'a mut Entity {
    entities.get_mut(id).expect("an entity the client has")
}

/// The ids of the entities that `transaction` changes or removes.
fn touched(transaction: &Transaction) -> Vec<EntityId> {
    let ids = transaction.edits.iter().filter_map(|edit| match edit {
        Edit::Add { .. } => None,
        Edit::Remove { id }
        | Edit::SetTransform { id, .. }
        | Edit::SetMaterial { id, .. }
        | Edit::SetData { id, .. } => Some(*id),
    });
    ids.collect()
}

fn not_finite() -> impl Strategy<Value = f64> {
    prop_oneof![Just(f64::NAN), Just(f64::INFINITY), Just(f64::NEG_INFINITY)]
}

/// A transform, finite but one in twenty times.
fn transform() -> impl Strategy<Value = Transform> {
    let finite = prop::array::uniform16(-1.0e3..1.0e3f64);
    prop_oneof![
        19 => finite.clone(),
        1 => (finite, 0..16usize, not_finite()).prop_map(|(mut transform, at, number)| {
            transform[at] = number;
            transform
        }),
    ]
}

/// A material, finite but one in twenty times.
fn material() -> impl Strategy<Value = Material> {
    let color = prop::array::uniform3(0.0..=1.0f64);
    let finite = (color, 0.0..=1.0f64).prop_map(|(color, opacity)| Material { color, opacity });
    prop_oneof![
        19 => finite.clone(),
        1 => (finite, 0..4usize, not_finite()).prop_map(|(mut material, at, number)| {
            match material.color.get_mut(at) {
                Some(color) => *color = number,
                None => material.opacity = number,
            }
            material
        }),
    ]
}

fn data() -> impl Strategy<Value = Data> {
    let name = select(vec!["mesh", "normals", "colours"]).prop_map(String::from);
    btree_map(name, any::<[u8; 32]>().prop_map(Handle::from_bytes), 0..3)
}

/// An entity the document has, but one in twenty times.
fn target() -> impl Strategy<Value = Target> {
    prop_oneof![
        19 => any::<Index>().prop_map(Target::Has),
        1 => (0..5u64).prop_map(Target::Hasnt),
    ]
}

fn planned() -> impl Strategy<Value = Planned> {
    let kind = select(vec!["mesh", "volume", "points", ""]).prop_map(String::from);
    let add = (kind, transform(), material(), data());
    prop_oneof![
        3 => add.prop_map(|(kind, transform, material, data)| {
            Planned::Add(kind, transform, material, data)
        }),
        1 => target().prop_map(Planned::Remove),
        2 => (target(), transform()).prop_map(|(target, t)| Planned::SetTransform(target, t)),
        2 => (target(), material()).prop_map(|(target, m)| Planned::SetMaterial(target, m)),
        2 => (target(), data()).prop_map(|(target, d)| Planned::SetData(target, d)),
    ]
}

/// Up to 40 transactions, of up to 4 edits, and without any one in twenty times.
fn plans() -> impl Strategy<Value = Vec<Plan>> {
    let edits = prop_oneof![1 => Just(vec![]), 19 => vec(planned(), 1..5)];
    let plan =
        (select(vec!["s1", "s2"]), 0..1000u32, edits).prop_map(|(session, command, edits)| Plan {
            session,
            command,
            edits,
        });
    vec(plan, 1..40)
}

proptest! {
    /// Each transaction is applied as the model applies it, or refused as the model refuses it,
    /// and then changes nothing. The version goes up by one for each transaction applied, and
    /// only then.
    #[test]
    fn a_transaction_is_applied_whole_or_not_at_all(plans in plans()) {
        for step in run(&plans) {
            match (&step.answer, &step.expected) {
                (Ok((next, change)), Ok(model)) => {
                    prop_assert_eq!(next.version().get(), step.before.version().get() + 1);
                    prop_assert_eq!(next.version().get(), model.version);
                    prop_assert_eq!(change.version, next.version());
                    prop_assert_eq!(&change.session, &step.transaction.session);
                    prop_assert_eq!(&change.command, &step.transaction.command);
                    prop_assert_eq!(entities(next), model.entities.clone());
                }
                (Err(refusal), Err(expected)) => prop_assert_eq!(refusal, expected),
                (answer, expected) => prop_assert!(
                    false,
                    "the document answered {:?}, the model {:?}, to {:?}",
                    answer.as_ref().map(|(next, _)| next.version()),
                    expected.as_ref().map(|model| model.version),
                    step.transaction
                ),
            }
        }
    }

    /// A change's operations, applied in order to the entities before it as a client applies
    /// them, make the entities after it. And no id is given twice.
    #[test]
    fn a_change_says_what_its_transaction_did(plans in plans()) {
        let mut given: Vec<EntityId> = vec![];
        for step in run(&plans) {
            let Ok((next, change)) = &step.answer else { continue };
            prop_assert_eq!(replay(entities(&step.before), change), entities(next));
            for operation in &change.operations {
                if let Operation::EntityAdded { entity } = operation {
                    prop_assert!(given.iter().all(|&id| id < entity.id), "{} again", entity.id);
                    given.push(entity.id);
                }
            }
        }
    }

    /// A version shares with the version before it each entity that its transaction didn't
    /// touch, and has its own copy of each one it changed.
    #[test]
    fn a_version_copies_only_what_its_transaction_changes(plans in plans()) {
        for step in run(&plans) {
            let Ok((next, _)) = &step.answer else { continue };
            let touched = touched(&step.transaction);
            for entity in next.entities() {
                let Some(before) = step.before.entity(entity.id) else { continue };
                prop_assert_eq!(
                    Arc::ptr_eq(before, entity),
                    !touched.contains(&entity.id),
                    "entity {}", entity.id
                );
            }
        }
    }
}

/// A folder of its own for each case that writes a journal, removed at its end.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static CASES: AtomicU64 = AtomicU64::new(0);
        let case = CASES.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!(
            "tetera2-document-properties-{}-{case}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        Folder(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A runtime for one run of a document. Dropping it stops the writer and closes the journal.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
}

/// Whether a command, sent again, is answered from the writer's window, as the window was: one
/// applied, or one whose id the window had. Other refusals are tried again.
fn remembered(answer: &Result<Applied, Refusal>) -> bool {
    matches!(answer, Ok(_) | Err(Refusal::Reused { .. }))
}

proptest! {
    // Each case flushes a line to disk for each transaction applied.
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Replayed from its journal, the document is the one that wrote it: the same snapshot, and
    /// digest, and the same answer to each command sent again. A plan's ids repeat, so the
    /// window has repeats and reused ids to remember.
    #[test]
    fn a_journal_replays_to_the_document_that_wrote_it(plans in plans()) {
        let folder = Folder::new();
        let path = folder.0.join("journal.jsonl");
        let transactions: Vec<Transaction> =
            run(&plans).into_iter().map(|step| step.transaction).collect();
        let (answers, kept) = runtime().block_on(async {
            let (document, _) = Document::open(&path).unwrap();
            let mut answers = vec![];
            for transaction in &transactions {
                answers.push(document.apply(transaction.clone()).await);
            }
            (answers, document.snapshot())
        });
        let applied = answers.iter().filter(|a| matches!(a, Ok(a) if !a.repeat)).count();

        let (replay, snapshot, again) = runtime().block_on(async {
            let (document, replay) = Document::open(&path).unwrap();
            let snapshot = document.snapshot();
            let mut again = vec![];
            for (transaction, answer) in transactions.iter().zip(&answers) {
                if remembered(answer) {
                    again.push(document.apply(transaction.clone()).await);
                }
            }
            (replay, snapshot, again)
        });
        prop_assert_eq!(replay, Replay { commands: applied as u64, torn: None, stopped: 0 });
        prop_assert_eq!(&*snapshot, &*kept);
        prop_assert_eq!(snapshot.digest(), kept.digest());
        let first = answers.iter().filter(|answer| remembered(answer));
        for (first, again) in first.zip(&again) {
            match first {
                Ok(applied) => {
                    let change = Arc::clone(&applied.change);
                    prop_assert_eq!(again, &Ok(Applied { change, repeat: true }));
                }
                refused => prop_assert_eq!(again, refused),
            }
        }
    }
}
