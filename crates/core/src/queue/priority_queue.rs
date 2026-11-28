use std::collections::BinaryHeap;
use uuid::Uuid;

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct QueuedItem {
    pub id: Uuid,
    pub priority: i32,
    pub enqueue_order: u64,
}

impl Ord for QueuedItem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.enqueue_order.cmp(&self.enqueue_order))
    }
}

impl PartialOrd for QueuedItem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Default)]
pub struct PriorityQueue {
    pub heap: BinaryHeap<QueuedItem>,
    pub counter: u64,
}

impl PriorityQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, id: Uuid, priority: i32) {
        self.counter = self.counter.saturating_add(1);
        self.heap.push(QueuedItem {
            id,
            priority,
            enqueue_order: self.counter,
        });
    }

    pub fn pop(&mut self) -> Option<Uuid> {
        self.heap.pop().map(|item| item.id)
    }

    pub fn remove(&mut self, id: Uuid) -> bool {
        let old_len = self.heap.len();
        let retained: Vec<QueuedItem> = self.heap.drain().filter(|i| i.id != id).collect();
        let removed = retained.len() < old_len;
        self.heap.extend(retained);
        removed
    }

    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    pub fn len(&self) -> usize {
        self.heap.len()
    }
}
