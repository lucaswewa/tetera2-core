//! The document at one version, which never changes, and how a transaction makes the next.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::transaction::{Edit, Refusal, Transaction};
use crate::{Change, Entity, EntityId, Operation, Version};

/// BLAKE3's context for [`Snapshot::digest`], so that no other hash is one of a snapshot's.
const DIGEST: &str = "tetera2-document 2026-12-19 snapshot digest";

/// The document at one version: its entities, which never change.
///
/// The writer makes one for each version and publishes it in an `Arc`, which its readers share.
/// Nothing else makes one, and nothing changes one once it's made.
#[derive(Debug, PartialEq)]
pub struct Snapshot {
    version: Version,
    /// Each entity in an `Arc` of its own: the version before shares those that the transaction
    /// that made this one didn't change.
    entities: BTreeMap<EntityId, Arc<Entity>>,
    /// The id that the next entity added gets: one more than the last given.
    next: u64,
}

impl Snapshot {
    /// The document before any transaction: version 0, without entities. The first entity's id
    /// is 1, so that 0 can mean no entity.
    pub(crate) fn empty() -> Snapshot {
        Snapshot {
            version: Version::new(0).expect("0 is a version"),
            entities: BTreeMap::new(),
            next: 1,
        }
    }

    /// Its version.
    pub fn version(&self) -> Version {
        self.version
    }

    /// The entity `id`, if the document has it at this version.
    pub fn entity(&self, id: EntityId) -> Option<&Arc<Entity>> {
        self.entities.get(&id)
    }

    /// Its entities, by id.
    pub fn entities(&self) -> impl ExactSizeIterator<Item = &Arc<Entity>> + DoubleEndedIterator {
        self.entities.values()
    }

    /// How many entities it has.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// A BLAKE3 hash of the snapshot: its version, the id the next entity gets, and each entity,
    /// field by field, each number by its bits.
    ///
    /// Equal snapshots have the same digest. Any difference gives another, even 0 for −0, short
    /// of a collision. A document replayed from its journal has the digest it had.
    pub fn digest(&self) -> Digest {
        let mut hash = blake3::Hasher::new_derive_key(DIGEST);
        hash.update(&self.version.get().to_le_bytes());
        hash.update(&self.next.to_le_bytes());
        count(&mut hash, self.entities.len());
        for entity in self.entities.values() {
            hash.update(&entity.id.get().to_le_bytes());
            text(&mut hash, &entity.kind);
            let material = &entity.material;
            let numbers = entity.transform.iter().chain(&material.color);
            for number in numbers.chain([&material.opacity]) {
                hash.update(&number.to_bits().to_le_bytes());
            }
            count(&mut hash, entity.data.len());
            for (name, handle) in &entity.data {
                text(&mut hash, name);
                hash.update(handle.as_bytes());
            }
        }
        Digest(*hash.finalize().as_bytes())
    }

    /// The snapshot that `transaction` makes of this one, at the next version, and its change;
    /// or why it's refused, which changes nothing. Only the writer calls it, so only the writer
    /// makes versions.
    pub(crate) fn after(&self, transaction: &Transaction) -> Result<(Snapshot, Change), Refusal> {
        // The map is copied, a pointer for each entity; the entities stay shared until an edit
        // changes one.
        let copy = Snapshot {
            version: self.version,
            entities: self.entities.clone(),
            next: self.next,
        };
        copy.into_after(transaction)
    }

    /// As [`Snapshot::after`], but this snapshot is used up, whether the transaction is applied
    /// or refused, so its map isn't copied: for a journal's replay, where no one reads the
    /// versions between. At 10,000 entities, the copy is most of a transaction's time.
    pub(crate) fn into_after(
        self,
        transaction: &Transaction,
    ) -> Result<(Snapshot, Change), Refusal> {
        let edits = &transaction.edits;
        if edits.is_empty() {
            return Err(Refusal::Empty);
        }
        let version = Version::new(self.version.get() + 1).map_err(|_| Refusal::Exhausted)?;
        let Snapshot {
            mut entities,
            mut next,
            ..
        } = self;
        let mut operations = Vec::with_capacity(edits.len());
        for (index, edit) in edits.iter().enumerate() {
            if !edit.is_finite() {
                return Err(Refusal::NotFinite { edit: index });
            }
            let missing = |id| Refusal::NoSuchEntity { edit: index, id };
            operations.push(match edit {
                Edit::Add {
                    kind,
                    transform,
                    material,
                    data,
                } => {
                    let id = EntityId::new(next).map_err(|_| Refusal::Exhausted)?;
                    next += 1;
                    let entity = Entity {
                        id,
                        kind: kind.clone(),
                        transform: *transform,
                        material: material.clone(),
                        data: data.clone(),
                    };
                    entities.insert(id, Arc::new(entity.clone()));
                    Operation::EntityAdded { entity }
                }
                &Edit::Remove { id } => {
                    entities.remove(&id).ok_or_else(|| missing(id))?;
                    Operation::EntityRemoved { id }
                }
                &Edit::SetTransform { id, transform } => {
                    changed(&mut entities, id)
                        .ok_or_else(|| missing(id))?
                        .transform = transform;
                    Operation::TransformChanged { id, transform }
                }
                Edit::SetMaterial { id, material } => {
                    let entity = changed(&mut entities, *id).ok_or_else(|| missing(*id))?;
                    entity.material = material.clone();
                    Operation::MaterialChanged {
                        id: *id,
                        material: material.clone(),
                    }
                }
                Edit::SetData { id, data } => {
                    changed(&mut entities, *id)
                        .ok_or_else(|| missing(*id))?
                        .data = data.clone();
                    Operation::DataChanged {
                        id: *id,
                        data: data.clone(),
                    }
                }
            });
        }
        let snapshot = Snapshot {
            version,
            entities,
            next,
        };
        let change = Change {
            version,
            session: transaction.session.clone(),
            command: transaction.command.clone(),
            operations,
        };
        Ok((snapshot, change))
    }
}

/// The entity `id` of `entities`, to change: a copy of its own if another version shares it.
fn changed(entities: &mut BTreeMap<EntityId, Arc<Entity>>, id: EntityId) -> Option<&mut Entity> {
    entities.get_mut(&id).map(Arc::make_mut)
}

/// A count, as the digest has it: before what it counts, so that no two snapshots hash the same
/// bytes.
fn count(hash: &mut blake3::Hasher, count: usize) {
    hash.update(&(count as u64).to_le_bytes());
}

/// Text, as the digest has it: its length, then its bytes.
fn text(hash: &mut blake3::Hasher, text: &str) {
    count(hash, text.len());
    hash.update(text.as_bytes());
}

/// A snapshot's digest ([`Snapshot::digest`]): 32 bytes, shown as 64 hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    /// Its bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Data, Handle, IDENTITY, Material};
    use tetera2_protocol::MAX_SAFE;

    const GREY: Material = Material {
        color: [0.5, 0.5, 0.5],
        opacity: 1.0,
    };

    fn id(id: u64) -> EntityId {
        EntityId::new(id).unwrap()
    }

    fn transaction(edits: Vec<Edit>) -> Transaction {
        Transaction {
            session: "s1".into(),
            command: "c1".into(),
            base: Version::new(0).unwrap(),
            edits,
        }
    }

    fn add(kind: &str) -> Edit {
        Edit::Add {
            kind: kind.into(),
            transform: IDENTITY,
            material: GREY,
            data: Data::new(),
        }
    }

    fn moved(id: EntityId, x: f64) -> Edit {
        let mut transform = IDENTITY;
        transform[12] = x;
        Edit::SetTransform { id, transform }
    }

    #[test]
    fn the_first_version_gives_the_first_entity_id_1() {
        let (snapshot, change) = Snapshot::empty()
            .after(&transaction(vec![add("mesh")]))
            .unwrap();
        assert_eq!(snapshot.version().get(), 1);
        let entity = snapshot.entity(id(1)).expect("entity 1");
        assert_eq!(entity.kind, "mesh");
        assert_eq!(change.version.get(), 1);
        assert_eq!(
            (change.session.as_str(), change.command.as_str()),
            ("s1", "c1")
        );
        assert_eq!(
            change.operations,
            [Operation::EntityAdded {
                entity: (**entity).clone()
            }]
        );
    }

    #[test]
    fn each_edit_finds_the_entities_as_the_edits_before_it_left_them() {
        let (snapshot, _) = Snapshot::empty()
            .after(&transaction(vec![
                add("mesh"),
                moved(id(1), 2.0),
                add("points"),
            ]))
            .unwrap();
        assert_eq!(snapshot.entity(id(1)).unwrap().transform[12], 2.0);
        assert_eq!(snapshot.len(), 2);
        let refused = snapshot.after(&transaction(vec![
            Edit::Remove { id: id(1) },
            moved(id(1), 3.0),
        ]));
        assert_eq!(
            refused.unwrap_err(),
            Refusal::NoSuchEntity { edit: 1, id: id(1) }
        );
    }

    #[test]
    fn a_transaction_without_edits_is_refused() {
        let refused = Snapshot::empty().after(&transaction(vec![]));
        assert_eq!(refused.unwrap_err(), Refusal::Empty);
    }

    #[test]
    fn numbers_that_json_cant_carry_are_refused() {
        let (snapshot, _) = Snapshot::empty()
            .after(&transaction(vec![add("mesh")]))
            .unwrap();
        let mut transform = IDENTITY;
        transform[5] = f64::NAN;
        let infinite = Material {
            opacity: f64::INFINITY,
            ..GREY
        };
        for edits in [
            vec![Edit::SetTransform {
                id: id(1),
                transform,
            }],
            vec![
                moved(id(1), 1.0),
                Edit::SetMaterial {
                    id: id(1),
                    material: infinite.clone(),
                },
            ],
            vec![
                add("points"),
                add("mesh"),
                Edit::Add {
                    kind: "mesh".into(),
                    transform: IDENTITY,
                    material: infinite,
                    data: Data::new(),
                },
            ],
        ] {
            let last = edits.len() - 1;
            let refused = snapshot.after(&transaction(edits.clone()));
            assert_eq!(
                refused.unwrap_err(),
                Refusal::NotFinite { edit: last },
                "{edits:?}"
            );
        }
    }

    #[test]
    fn an_id_is_never_given_twice() {
        let (one, _) = Snapshot::empty()
            .after(&transaction(vec![add("mesh"), Edit::Remove { id: id(1) }]))
            .unwrap();
        assert!(one.is_empty());
        let (two, _) = one.after(&transaction(vec![add("mesh")])).unwrap();
        assert_eq!(two.entities().map(|e| e.id.get()).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn past_the_last_version_or_id_the_document_refuses() {
        let last = Snapshot {
            version: Version::MAX,
            ..Snapshot::empty()
        };
        let refused = last.after(&transaction(vec![add("mesh")]));
        assert_eq!(refused.unwrap_err(), Refusal::Exhausted);

        let (full, _) = Snapshot {
            next: MAX_SAFE,
            ..Snapshot::empty()
        }
        .after(&transaction(vec![add("mesh")]))
        .unwrap();
        assert!(full.entity(EntityId::MAX).is_some(), "the last id is given");
        let refused = full.after(&transaction(vec![add("mesh")]));
        assert_eq!(refused.unwrap_err(), Refusal::Exhausted);
        let (moved, _) = full
            .after(&transaction(vec![moved(EntityId::MAX, 1.0)]))
            .unwrap();
        assert_eq!(moved.version().get(), 2, "other edits still apply");
    }

    #[test]
    fn a_version_copies_only_the_entities_it_changes() {
        let handle = Handle::from_bytes([7; 32]);
        let (before, _) = Snapshot::empty()
            .after(&transaction(vec![
                add("mesh"),
                add("points"),
                add("volume"),
            ]))
            .unwrap();
        let (after, _) = before
            .after(&transaction(vec![
                moved(id(1), 1.0),
                Edit::SetData {
                    id: id(3),
                    data: Data::from([("volume".into(), handle)]),
                },
            ]))
            .unwrap();
        let shared = |n| Arc::ptr_eq(before.entity(id(n)).unwrap(), after.entity(id(n)).unwrap());
        assert!(!shared(1), "moved, so copied");
        assert!(shared(2), "untouched, so shared");
        assert!(!shared(3), "its data changed, so copied");
        assert_eq!(
            before.entity(id(1)).unwrap().transform,
            IDENTITY,
            "the copy changed"
        );
        assert!(before.entity(id(3)).unwrap().data.is_empty());
    }

    /// The snapshot that `transactions` make, in order, of the empty one.
    fn made(transactions: &[Vec<Edit>]) -> Snapshot {
        let mut snapshot = Snapshot::empty();
        for edits in transactions {
            snapshot = snapshot.after(&transaction(edits.clone())).unwrap().0;
        }
        snapshot
    }

    #[test]
    fn equal_snapshots_have_one_digest_however_they_were_made() {
        let mut there = IDENTITY;
        there[12] = 2.5;
        let placed = Edit::Add {
            kind: "mesh".into(),
            transform: there,
            material: GREY,
            data: Data::new(),
        };
        let one = made(&[vec![add("mesh")], vec![moved(id(1), 2.5)]]);
        let other = made(&[
            vec![placed],
            vec![Edit::SetMaterial {
                id: id(1),
                material: GREY,
            }],
        ]);
        assert_eq!(one, other);
        assert_eq!(one.digest(), other.digest());
        assert_eq!(one.digest().to_string().len(), 64);
    }

    #[test]
    fn any_difference_gives_another_digest() {
        let handle = |byte| Handle::from_bytes([byte; 32]);
        let data = |name: &str, byte| Edit::SetData {
            id: id(1),
            data: Data::from([(name.into(), handle(byte))]),
        };
        let mut nudged = IDENTITY;
        nudged[0] = 1.0_f64.next_up();
        let base = vec![add("mesh")];
        let variants = [
            made(std::slice::from_ref(&base)),
            made(&[vec![add("mesh ")]]),
            made(&[base.clone(), vec![moved(id(1), 0.0)]]),
            made(&[base.clone(), vec![moved(id(1), -0.0)]]),
            made(&[
                base.clone(),
                vec![Edit::SetTransform {
                    id: id(1),
                    transform: nudged,
                }],
            ]),
            made(&[
                base.clone(),
                vec![Edit::SetMaterial {
                    id: id(1),
                    material: Material {
                        opacity: 0.5,
                        ..GREY
                    },
                }],
            ]),
            made(&[base.clone(), vec![data("mesh", 1)]]),
            made(&[base.clone(), vec![data("mesh", 2)]]),
            made(&[base.clone(), vec![data("normals", 1)]]),
            // The same entities at the same version, but the next id.
            made(&[
                base.clone(),
                vec![moved(id(1), 0.0)],
                vec![moved(id(1), 0.0)],
            ]),
            made(&[base, vec![add("points")], vec![Edit::Remove { id: id(2) }]]),
        ];
        let digests: std::collections::HashSet<Digest> =
            variants.iter().map(Snapshot::digest).collect();
        assert_eq!(digests.len(), variants.len(), "{digests:?}");
    }
}
