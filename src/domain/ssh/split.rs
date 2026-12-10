//! Terminal split layouts, as in the Flutter app: a tree of panes, each a
//! session, grouped into workspaces. Dropping a session on a pane's edge
//! splits that pane; dividers move by weight.

/// `Row` puts panes side by side, `Column` stacks them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Axis {
    Row,
    Column,
}

/// The edge of a pane a session was dropped on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    /// The side of a pane nearest a point in it, `x` and `y` from 0 to 1:
    /// the pane cut along its diagonals into four.
    pub fn nearest(x: f32, y: f32) -> Side {
        [(x, Side::Left), (1. - x, Side::Right), (y, Side::Top), (1. - y, Side::Bottom)].into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).map_or(Side::Right, |(_, s)| s)
    }

    pub fn axis(self) -> Axis {
        match self {
            Side::Left | Side::Right => Axis::Row,
            Side::Top | Side::Bottom => Axis::Column,
        }
    }
}

/// A pane's smallest and largest weight, the Flutter app's limits.
const MIN_WEIGHT: f32 = 0.18;
const MAX_WEIGHT: f32 = 8.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Split {
    Leaf(String),
    Branch { axis: Axis, children: Vec<Split>, weights: Vec<f32> },
}

impl Split {
    /// Session ids, left to right and top to bottom.
    pub fn ids(&self) -> Vec<&str> {
        match self {
            Split::Leaf(id) => vec![id.as_str()],
            Split::Branch { children, .. } => children.iter().flat_map(Split::ids).collect(),
        }
    }

    /// Puts `new` in the pane of `old`.
    pub fn rename(&mut self, old: &str, new: &str) {
        match self {
            Split::Leaf(id) if id == old => *id = new.to_owned(),
            Split::Leaf(_) => {}
            Split::Branch { children, .. } => children.iter_mut().for_each(|c| c.rename(old, new)),
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids().contains(&id)
    }

    /// Weights, one per child, each within the limits; 1 each if they do not match.
    pub fn weights(&self) -> Vec<f32> {
        match self {
            Split::Leaf(_) => vec![],
            Split::Branch { children, weights, .. } if weights.len() == children.len() => {
                weights.iter().map(|w| if w.is_finite() { w.clamp(MIN_WEIGHT, MAX_WEIGHT) } else { 1.0 }).collect()
            }
            Split::Branch { children, .. } => vec![1.0; children.len()],
        }
    }

    /// Splits the `target` pane: `new` goes on `side` of it, half and half.
    pub fn insert(self, target: &str, new: &str, side: Side) -> Split {
        match self {
            Split::Leaf(id) if id == target => {
                let (old, new) = (Split::Leaf(id), Split::Leaf(new.to_owned()));
                let children = match side {
                    Side::Left | Side::Top => vec![new, old],
                    Side::Right | Side::Bottom => vec![old, new],
                };
                Split::Branch { axis: side.axis(), children, weights: vec![1.0, 1.0] }
            }
            leaf @ Split::Leaf(_) => leaf,
            branch @ Split::Branch { .. } => {
                let weights = branch.weights();
                let Split::Branch { axis, children, .. } = branch else { unreachable!() };
                Split::Branch { axis, children: children.into_iter().map(|c| c.insert(target, new, side)).collect(), weights }
            }
        }
    }

    /// Takes pane `id` out. A branch left with one child becomes that child;
    /// None when nothing is left.
    pub fn remove(self, id: &str) -> Option<Split> {
        match self {
            Split::Leaf(ref leaf) if leaf == id => None,
            leaf @ Split::Leaf(_) => Some(leaf),
            branch @ Split::Branch { .. } => {
                let weights = branch.weights();
                let Split::Branch { axis, children, .. } = branch else { unreachable!() };
                let (children, weights): (Vec<Split>, Vec<f32>) =
                    children.into_iter().zip(weights).filter_map(|(c, w)| c.remove(id).map(|c| (c, w))).unzip();
                match children.len() {
                    0 => None,
                    1 => children.into_iter().next(),
                    _ => Some(Split::Branch { axis, children, weights }),
                }
            }
        }
    }

    /// Moves divider `divider` of the branch at `path` (child indexes from the
    /// root) to `fraction` of that branch's length, keeping both panes at least
    /// the minimum weight.
    pub fn resize(&mut self, path: &[usize], divider: usize, fraction: f32) {
        let node = path.iter().try_fold(self, |node, &i| match node {
            Split::Branch { children, .. } => children.get_mut(i),
            Split::Leaf(_) => None,
        });
        let Some(node) = node else { return };
        let mut w = node.weights();
        let Split::Branch { weights, .. } = node else { return };
        if divider + 1 >= w.len() || !fraction.is_finite() {
            return;
        }
        let (total, before): (f32, f32) = (w.iter().sum(), w[..divider].iter().sum());
        let pair = w[divider] + w[divider + 1];
        w[divider] = (fraction * total - before).clamp(MIN_WEIGHT, pair - MIN_WEIGHT);
        w[divider + 1] = pair - w[divider];
        *weights = w;
    }
}

/// Panes shown together, listed as one entry beside the single sessions.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: u64,
    pub label: String,
    pub root: Split,
}

/// The split workspaces of the Terminals view.
#[derive(Debug, Default)]
pub struct Groups {
    pub list: Vec<Group>,
    /// Groups made so far; names the next one.
    made: u64,
}

impl Groups {
    pub fn of(&self, id: &str) -> Option<&Group> {
        self.list.iter().find(|g| g.root.contains(id))
    }

    pub fn get(&self, group: u64) -> Option<&Group> {
        self.list.iter().find(|g| g.id == group)
    }

    /// A reconnected session keeps its pane.
    pub fn rename(&mut self, old: &str, new: &str) {
        self.list.iter_mut().for_each(|g| g.root.rename(old, new));
    }

    /// Names workspace `group`; a blank name keeps the old one.
    pub fn set_label(&mut self, group: u64, label: &str) {
        let label = label.trim();
        if let Some(g) = self.list.iter_mut().find(|g| g.id == group).filter(|_| !label.is_empty()) {
            g.label = label.to_owned();
        }
    }

    /// Takes session `id` out of every group; a group of one dissolves.
    pub fn remove(&mut self, id: &str) {
        for g in &mut self.list {
            if g.root.contains(id) {
                let root = std::mem::replace(&mut g.root, Split::Leaf(String::new()));
                g.root = root.remove(id).unwrap_or(Split::Leaf(String::new()));
            }
        }
        self.list.retain(|g| g.root.ids().len() > 1);
    }

    /// Drops session `dragged` on `side` of the pane `target`: into `target`'s
    /// group, or a new group of the two. Returns the group, None for a drop on itself.
    pub fn split(&mut self, target: &str, dragged: &str, side: Side) -> Option<u64> {
        if target == dragged {
            return None;
        }
        if let Some(g) = self.list.iter_mut().find(|g| g.root.contains(target)) {
            let root = std::mem::replace(&mut g.root, Split::Leaf(String::new()));
            let root = root.remove(dragged).unwrap_or(Split::Leaf(target.to_owned()));
            g.root = root.insert(target, dragged, side);
            let id = g.id;
            self.list.iter_mut().filter(|g| g.id != id).for_each(|g| {
                let root = std::mem::replace(&mut g.root, Split::Leaf(String::new()));
                g.root = root.remove(dragged).unwrap_or(Split::Leaf(String::new()));
            });
            self.list.retain(|g| g.root.ids().len() > 1);
            return Some(id);
        }
        self.remove(dragged);
        self.made += 1;
        let label = if self.made == 1 { "Workspace".to_owned() } else { format!("Workspace-{}", self.made - 1) };
        let root = Split::Leaf(target.to_owned()).insert(target, dragged, side);
        self.list.push(Group { id: self.made, label, root });
        Some(self.made)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_takes_a_new_name_but_not_a_blank_one() {
        let mut g = Groups::default();
        let id = g.split("a", "b", Side::Right).unwrap();
        g.set_label(id, "  prod  ");
        assert_eq!(g.get(id).unwrap().label, "prod");
        g.set_label(id, "   ");
        assert_eq!(g.get(id).unwrap().label, "prod");
    }

    #[test]
    fn a_point_splits_toward_its_nearest_edge() {
        assert_eq!(Side::nearest(0.1, 0.5), Side::Left);
        assert_eq!(Side::nearest(0.9, 0.5), Side::Right);
        assert_eq!(Side::nearest(0.5, 0.1), Side::Top);
        assert_eq!(Side::nearest(0.5, 0.9), Side::Bottom);
        // Near a corner, the nearer of its two edges.
        assert_eq!(Side::nearest(0.05, 0.1), Side::Left);
        assert_eq!(Side::nearest(0.9, 0.97), Side::Bottom);
    }

    fn leaf(id: &str) -> Split {
        Split::Leaf(id.into())
    }

    #[test]
    fn a_reconnected_session_keeps_its_pane() {
        let mut g = Groups::default();
        g.split("a", "b", Side::Right);
        g.rename("b", "c");
        assert_eq!(g.list[0].root.ids(), ["a", "c"]);
        assert!(g.of("b").is_none());
    }

    #[test]
    fn insert_puts_the_new_pane_on_the_dropped_side() {
        let s = leaf("a").insert("a", "b", Side::Left);
        assert_eq!(s, Split::Branch { axis: Axis::Row, children: vec![leaf("b"), leaf("a")], weights: vec![1.0, 1.0] });
        let s = leaf("a").insert("a", "b", Side::Bottom);
        assert_eq!(s.ids(), ["a", "b"]);
        assert!(matches!(s, Split::Branch { axis: Axis::Column, .. }));
    }

    #[test]
    fn nested_splits_make_four_panes() {
        let s = leaf("a").insert("a", "b", Side::Right).insert("a", "c", Side::Bottom).insert("b", "d", Side::Bottom);
        assert_eq!(s.ids(), ["a", "c", "b", "d"]);
    }

    #[test]
    fn remove_collapses_and_keeps_weights() {
        let s = Split::Branch { axis: Axis::Row, children: vec![leaf("a"), leaf("b"), leaf("c")], weights: vec![2.0, 1.0, 1.0] };
        let s = s.remove("b").unwrap();
        assert_eq!(s, Split::Branch { axis: Axis::Row, children: vec![leaf("a"), leaf("c")], weights: vec![2.0, 1.0] });
        assert_eq!(s.clone().remove("a"), Some(leaf("c")));
        assert_eq!(leaf("a").remove("a"), None);
    }

    #[test]
    fn resize_moves_one_divider_within_limits() {
        let mut s = leaf("a").insert("a", "b", Side::Right).insert("b", "c", Side::Right);
        // Root: [a, [b, c]]; the inner branch is child 1.
        s.resize(&[], 0, 0.25);
        assert_eq!(s.weights(), [0.5, 1.5]);
        s.resize(&[1], 0, 0.0);
        let Split::Branch { children, .. } = &s else { panic!() };
        assert_eq!(children[1].weights(), [MIN_WEIGHT, 2.0 - MIN_WEIGHT]);
        s.resize(&[], 5, 0.5);
        assert_eq!(s.weights(), [0.5, 1.5], "a divider that does not exist changes nothing");
    }

    #[test]
    fn weights_fall_back_when_wrong() {
        let s = Split::Branch { axis: Axis::Row, children: vec![leaf("a"), leaf("b")], weights: vec![f32::NAN, 100.0] };
        assert_eq!(s.weights(), [1.0, MAX_WEIGHT]);
        let s = Split::Branch { axis: Axis::Row, children: vec![leaf("a"), leaf("b")], weights: vec![] };
        assert_eq!(s.weights(), [1.0, 1.0]);
    }

    #[test]
    fn groups_form_grow_move_and_dissolve() {
        let mut g = Groups::default();
        assert_eq!(g.split("a", "a", Side::Left), None);
        let first = g.split("a", "b", Side::Right).unwrap();
        assert_eq!(g.get(first).unwrap().label, "Workspace");
        assert_eq!(g.split("b", "c", Side::Bottom), Some(first));
        assert_eq!(g.get(first).unwrap().root.ids(), ["a", "b", "c"]);
        // Moving c into a new pair takes it out of the first group.
        let second = g.split("x", "c", Side::Left).unwrap();
        assert_eq!(g.get(second).unwrap().label, "Workspace-1");
        assert_eq!(g.get(first).unwrap().root.ids(), ["a", "b"]);
        assert_eq!(g.of("c").map(|g| g.id), Some(second));
        // A group left with one pane dissolves.
        g.remove("a");
        assert!(g.get(first).is_none());
        assert!(g.of("b").is_none());
    }

    #[test]
    fn moving_a_pane_within_its_group() {
        let mut g = Groups::default();
        let id = g.split("a", "b", Side::Right).unwrap();
        g.split("a", "c", Side::Right);
        // Drop b under c: b leaves its old place first.
        g.split("c", "b", Side::Bottom);
        assert_eq!(g.get(id).unwrap().root.ids(), ["a", "c", "b"]);
    }
}
