//! C2.2's test program: a hundred transactions from four tasks at once. It prints the versions
//! in order, each with the session and the command that made it, then the entities at the last
//! version.
//!
//! ```powershell
//! cargo run -p tetera2-document --example transactions
//! ```

use tetera2_document::{
    Data, Document, Edit, EntityId, Handle, IDENTITY, Material, Operation, Transaction,
};

const TASKS: u8 = 4;
const EACH: u8 = 25;

#[tokio::main]
async fn main() {
    let document = Document::start();
    let tasks: Vec<_> = (1..=TASKS)
        .map(|task| {
            let document = document.clone();
            tokio::spawn(async move { edit(&document, task).await })
        })
        .collect();
    let mut versions = vec![];
    for task in tasks {
        versions.extend(task.await.expect("a task finishes"));
    }
    versions.sort_unstable();
    for (_, line) in versions {
        println!("{line}");
    }

    let last = document.snapshot();
    println!();
    println!("version {}: {} entities", last.version(), last.len());
    for entity in last.entities() {
        let [x, y, z] = [12, 13, 14].map(|i| entity.transform[i]);
        let [r, g, b] = entity.material.color;
        let data: Vec<&str> = entity.data.keys().map(String::as_str).collect();
        println!(
            "  {:>2}  {:<6}  at ({x}, {y}, {z})  colour ({r}, {g}, {b}), opacity {:.2}  data {data:?}",
            entity.id, entity.kind, entity.material.opacity
        );
    }
}

/// One task's 25 transactions, one after another: it adds a mesh, moves it and changes how it
/// looks, then adds points and gives the mesh its data in one transaction. What each made, by
/// version.
async fn edit(document: &Document, task: u8) -> Vec<(u64, String)> {
    let session = format!("s{task}");
    let mut versions = vec![];
    let colour = [0.25 * f64::from(task), 0.5, 1.0 - 0.25 * f64::from(task)];
    let mut mesh = None;
    for n in 1..=EACH {
        let edits = match mesh {
            None => vec![add("mesh", f64::from(task), colour)],
            Some(id) if n == EACH => vec![
                add("points", f64::from(task), colour),
                Edit::SetData {
                    id,
                    data: Data::from([("mesh".into(), Handle::from_bytes([task; 32]))]),
                },
            ],
            Some(id) if n % 2 == 1 => {
                let mut transform = IDENTITY;
                transform[12] = f64::from(task);
                transform[13] = f64::from(n);
                vec![Edit::SetTransform { id, transform }]
            }
            Some(id) => vec![Edit::SetMaterial {
                id,
                material: Material {
                    color: colour,
                    opacity: f64::from(n) / f64::from(EACH),
                },
            }],
        };
        let transaction = Transaction {
            session: session.clone(),
            command: format!("c{n}"),
            base: document.snapshot().version(),
            edits,
            job: None,
        };
        let applied = document.apply(transaction).await.expect("applied");
        let change = &applied.change;
        if let Some(Operation::EntityAdded { entity }) = change.operations.first() {
            mesh = mesh.or(Some(entity.id));
        }
        let operations: Vec<String> = change.operations.iter().map(describe).collect();
        let line = format!(
            "v{:<3}  {}  {:<3}  {}",
            change.version,
            change.session,
            change.command,
            operations.join(", ")
        );
        versions.push((change.version.get(), line));
    }
    versions
}

fn add(kind: &str, x: f64, colour: [f64; 3]) -> Edit {
    let mut transform = IDENTITY;
    transform[12] = x;
    Edit::Add {
        kind: kind.into(),
        transform,
        material: Material {
            color: colour,
            opacity: 1.0,
        },
        data: Data::new(),
    }
}

/// An operation, in a few words.
fn describe(operation: &Operation) -> String {
    let (op, id): (&str, EntityId) = match operation {
        Operation::EntityAdded { entity } => ("added", entity.id),
        Operation::EntityRemoved { id } => ("removed", *id),
        Operation::TransformChanged { id, .. } => ("moved", *id),
        Operation::MaterialChanged { id, .. } => ("material changed", *id),
        Operation::DataChanged { id, .. } => ("data changed", *id),
    };
    format!("entity {id} {op}")
}
