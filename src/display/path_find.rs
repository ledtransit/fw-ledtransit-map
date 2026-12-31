// Paths over the map's pixel locations along the tracks (A*), honoring
// transit modes, track directions (no U-turns, no switching track sets) and
// the lines edges are named for (see LocPixEdge::lines)
use esp_hal::rng::Rng;

use crate::{
    config::{CONFIG, LocPixEdge, LocPixNode},
    util::NonMax,
};

const LOC_COUNT: usize = CONFIG.cfg.loc_pix_nodes.len();
const ANY_DIR: u16 = u16::MAX;

// The search goes over arrivals: a location as arrived at over one of its
// edges, the edge back (each way in keeps its own way there, e.g. U1 and U2
// at Gleisdreieck). A location's arrivals are numbered from FIRST_ARRIVAL
const ARRIVAL_COUNT: usize = {
    let mut count = 0;
    let mut nodes = CONFIG.cfg.loc_pix_nodes;
    while let [node, rest @ ..] = nodes {
        count += node.edges.len();
        nodes = rest;
    }
    count
};
const _: () = assert!(ARRIVAL_COUNT < u16::MAX as usize);

static FIRST_ARRIVAL: [u16; LOC_COUNT] = {
    let mut first = [0; LOC_COUNT];
    let mut count = 0;
    let mut nodes = CONFIG.cfg.loc_pix_nodes;
    while let [node, rest @ ..] = nodes {
        first[LOC_COUNT - nodes.len()] = count;
        count += node.edges.len() as u16;
        nodes = rest;
    }
    first
};

// An arrival to expand, with the way it was reached
#[derive(Copy, Clone)]
struct OpenNode {
    loc_idx: u16,
    arrival: NonMax<u16>,   // None at the start
    came_from: NonMax<u16>, // The previous arrival, none from the start
    edge_idx: u8,           // The edge taken at the previous location
    modes: u8,
    g: u32,
    f: u32,
}

const START_NODE: OpenNode = OpenNode {
    loc_idx: 0,
    arrival: NonMax::NONE,
    came_from: NonMax::NONE,
    edge_idx: 0,
    modes: 0,
    g: 0,
    f: 0,
};

// The shortest way to an arrival, once expanded
#[derive(Copy, Clone)]
struct CameFrom {
    arrival: NonMax<u16>, // The previous arrival, none from the start
    edge_idx: u8,         // The edge taken at the previous location
}

const NOT_EXPANDED: CameFrom = CameFrom {
    arrival: NonMax::NONE,
    edge_idx: u8::MAX,
};

#[derive(Copy, Clone, Default)]
pub struct LocPixEdgeDirected {
    pub from_loc: u16,
    pub from_pix: u16,
}

#[derive(defmt::Format)]
pub enum PathFindError {
    OutOfMemory,
    NoPathFound,
}

impl core::fmt::Display for PathFindError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PathFindError::OutOfMemory => write!(f, "OutOfMemory"),
            PathFindError::NoPathFound => write!(f, "NoPathFound"),
        }
    }
}

// Arrival direction and transit modes at the end of a path
#[derive(Copy, Clone)]
struct PathEndState {
    dir: u16,
    modes: u8,
}

// A path found into path_buf
struct Segment {
    len: usize,
    end: PathEndState,
    cost: u32,
}

struct SearchBuffers<const MAX_OPEN: usize> {
    open_heap: [OpenNode; MAX_OPEN],
    came_from: [CameFrom; ARRIVAL_COUNT],
}

/// Finds paths with fixed-size buffers: at most MAX_OPEN open nodes, and
/// paths of at most MAX_PATH locations.
pub struct PathFinder<const MAX_OPEN: usize, const MAX_PATH: usize> {
    search: SearchBuffers<MAX_OPEN>,
    path_buf: [LocPixEdgeDirected; MAX_PATH],
}

impl<const MAX_OPEN: usize, const MAX_PATH: usize> PathFinder<MAX_OPEN, MAX_PATH> {
    pub fn new() -> Self {
        PathFinder {
            search: SearchBuffers {
                open_heap: [START_NODE; MAX_OPEN],
                came_from: [NOT_EXPANDED; ARRIVAL_COUNT],
            },
            path_buf: [Default::default(); MAX_PATH],
        }
    }

    /// The shortest path from start to goal, through via if given, on the
    /// edges for the line (a line_mask), else (e.g. on a diversion) on any.
    /// Each entry is a location with the pixel the path leaves it at (the
    /// goal: arrives).
    pub fn find(
        &mut self,
        start_loc_idx: u16,
        via_loc_idx: Option<u16>,
        goal_loc_idx: u16,
        line: u32,
    ) -> Result<&[LocPixEdgeDirected], PathFindError> {
        let len = match self.find_on(start_loc_idx, via_loc_idx, goal_loc_idx, Some(line)) {
            Err(_) if !CONFIG.cfg.line_names.is_empty() => {
                self.find_on(start_loc_idx, via_loc_idx, goal_loc_idx, None)?
            }
            result => result?,
        };
        Ok(&self.path_buf[..len])
    }

    // The path's length in path_buf; on any edge without line
    fn find_on(
        &mut self,
        start_loc_idx: u16,
        via_loc_idx: Option<u16>,
        goal_loc_idx: u16,
        line: Option<u32>,
    ) -> Result<usize, PathFindError> {
        // Via location is only meaningful if it is distinct from start and goal
        let Some(via_loc_idx) =
            via_loc_idx.filter(|&via| via != start_loc_idx && via != goal_loc_idx)
        else {
            let segment = find_segment(
                &mut self.search,
                start_loc_idx,
                goal_loc_idx,
                None,
                None,
                line,
                &mut self.path_buf,
            )?;
            return Ok(segment.len);
        };

        // Arriving at via one way can leave only a long way on (on the Ring at
        // Westkreuz for the Stadtbahn) or none (on U1 at Gleisdreieck for U2):
        // of the ways into via, the shortest in total
        let via_edges = CONFIG.cfg.loc_pix_nodes[via_loc_idx as usize].edges;
        let mut best: Option<(u32, u16)> = None;
        let mut last_found = None;
        let mut error = PathFindError::NoPathFound;
        for (edge_idx, edge) in via_edges.iter().enumerate() {
            if via_edges[..edge_idx].iter().any(|e| e.dir == edge.dir) {
                continue;
            }
            last_found = None;
            match self.find_through(start_loc_idx, via_loc_idx, goal_loc_idx, edge.dir, line) {
                Ok((len, cost)) => {
                    if best.is_none_or(|(best_cost, _)| cost < best_cost) {
                        best = Some((cost, edge.dir));
                    }
                    last_found = Some((len, edge.dir));
                }
                Err(PathFindError::OutOfMemory) => error = PathFindError::OutOfMemory,
                Err(PathFindError::NoPathFound) => {}
            }
        }
        let Some((_, best_dir)) = best else {
            return Err(error);
        };
        // path_buf holds the last way tried
        match last_found {
            Some((len, dir)) if dir == best_dir => Ok(len),
            _ => self
                .find_through(start_loc_idx, via_loc_idx, goal_loc_idx, best_dir, line)
                .map(|(len, _)| len),
        }
    }

    // The path's length in path_buf and its cost, arriving at via in via_dir
    fn find_through(
        &mut self,
        start_loc_idx: u16,
        via_loc_idx: u16,
        goal_loc_idx: u16,
        via_dir: u16,
        line: Option<u32>,
    ) -> Result<(usize, u32), PathFindError> {
        // To via only by the transit modes that also reach the goal (no U-Bahn
        // to a station shared with an S-Bahn-only goal)
        let goal_modes = CONFIG.cfg.loc_pix_nodes[goal_loc_idx as usize].modes;
        let first = find_segment(
            &mut self.search,
            start_loc_idx,
            via_loc_idx,
            Some(PathEndState {
                dir: ANY_DIR,
                modes: goal_modes,
            }),
            Some(via_dir),
            line,
            &mut self.path_buf,
        )?;

        // Continuing with the arrival direction and transit modes at via (no
        // U-turn or change of modes there). Overwrites the first segment's last
        // entry (via, with its incoming pixel) with via and its outgoing pixel
        let second = find_segment(
            &mut self.search,
            via_loc_idx,
            goal_loc_idx,
            Some(first.end),
            None,
            line,
            &mut self.path_buf[first.len - 1..],
        )?;

        Ok((
            first.len - 1 + second.len,
            first.cost.saturating_add(second.cost),
        ))
    }
}

/// The bit of the line among the lines edges are named for, 0 if none.
/// Names compare without spaces and case ("S 75" is "S75").
pub fn line_mask(name: &str) -> u32 {
    fn normalized(name: &str) -> impl Iterator<Item = u8> + '_ {
        name.bytes()
            .filter(|&byte| byte != b' ')
            .map(|byte| byte.to_ascii_uppercase())
    }
    CONFIG
        .cfg
        .line_names
        .iter()
        .position(|line_name| normalized(line_name).eq(normalized(name)))
        .map_or(0, |idx| 1 << idx)
}

// A* over arrivals: an arrival is expanded once, by its shortest way (the
// Manhattan heuristic never overestimates)
fn find_segment<const MAX_OPEN: usize>(
    search: &mut SearchBuffers<MAX_OPEN>,
    start_loc_idx: u16,
    goal_loc_idx: u16,
    start_state: Option<PathEndState>,
    goal_dir: Option<u16>,
    line: Option<u32>,
    path_buf: &mut [LocPixEdgeDirected],
) -> Result<Segment, PathFindError> {
    let loc_nodes = CONFIG.cfg.loc_pix_nodes;
    let SearchBuffers {
        open_heap,
        came_from,
    } = search;
    came_from.fill(NOT_EXPANDED);
    if start_loc_idx == goal_loc_idx {
        return Err(PathFindError::NoPathFound);
    }

    let start_loc = &loc_nodes[start_loc_idx as usize];
    let goal_loc = &loc_nodes[goal_loc_idx as usize];
    let start_dir = start_state.map_or(ANY_DIR, |s| s.dir);
    // Manhattan distance
    let distance = |from: &LocPixNode, to: &LocPixNode| {
        from.lat_e7
            .abs_diff(to.lat_e7)
            .saturating_add(from.lng_e7.abs_diff(to.lng_e7))
    };

    let mut heap_len = 0;
    heap_push(
        open_heap,
        &mut heap_len,
        OpenNode {
            loc_idx: start_loc_idx,
            modes: start_loc.modes & goal_loc.modes & start_state.map_or(u8::MAX, |s| s.modes),
            ..START_NODE
        },
    )?;

    while heap_len > 0 {
        let current = heap_pop(open_heap, &mut heap_len);
        let cur_loc = &loc_nodes[current.loc_idx as usize];

        // The direction arrived in and the pixel entered at (none at the start)
        let (cur_dir, entered_at) = match current.arrival.as_option() {
            None => (start_dir, None),
            Some(arrival) => {
                if came_from[arrival as usize].edge_idx != NOT_EXPANDED.edge_idx {
                    continue;
                }
                came_from[arrival as usize] = CameFrom {
                    arrival: current.came_from,
                    edge_idx: current.edge_idx,
                };
                let back = arrival_edge(current.loc_idx, arrival);
                if current.loc_idx == goal_loc_idx {
                    return Ok(Segment {
                        len: reconstruct_path(came_from, goal_loc_idx, arrival, path_buf)?,
                        end: PathEndState {
                            dir: back.dir,
                            modes: current.modes,
                        },
                        cost: current.g,
                    });
                }
                let prev_loc = &loc_nodes[back.to_loc as usize];
                (
                    back.dir,
                    Some(prev_loc.edges[current.edge_idx as usize].to_pix),
                )
            }
        };

        for (edge_idx, edge) in cur_loc.edges.iter().enumerate() {
            // Where an edge to the same location names the line, its trains
            // only take the edges naming it there, other trains those naming none
            let takes_edge = line.is_none_or(|line| {
                let named = |e: &LocPixEdge| e.to_loc == edge.to_loc && e.lines & line != 0;
                if cur_loc.edges.iter().any(named) {
                    named(edge)
                } else {
                    edge.lines == 0
                }
            });
            if !takes_edge {
                continue;
            }
            if cur_dir != ANY_DIR && !is_track_compatible(cur_dir, edge.dir) {
                continue;
            }
            let succ_loc = &loc_nodes[edge.to_loc as usize];
            // E.g. subway can't route to a light-rail-only location
            let mode_overlap = current.modes & succ_loc.modes;
            if mode_overlap == 0 {
                continue;
            }
            // Leaving on another pixel than entered at costs 1 more: of
            // parallel edges, the one staying in the arrival's LED group
            let g = current
                .g
                .saturating_add(distance(cur_loc, succ_loc))
                .saturating_add(u32::from(
                    entered_at.is_some_and(|pix| pix != edge.from_pix),
                ));
            let f = g.saturating_add(distance(succ_loc, goal_loc));

            for (back_idx, back) in succ_loc.edges.iter().enumerate() {
                if back.to_loc != current.loc_idx {
                    continue;
                }
                let succ_arrival = FIRST_ARRIVAL[edge.to_loc as usize] + back_idx as u16;
                if came_from[succ_arrival as usize].edge_idx != NOT_EXPANDED.edge_idx {
                    continue;
                }
                // Into the goal only in the direction asked for
                if edge.to_loc == goal_loc_idx && goal_dir.is_some_and(|dir| back.dir != dir) {
                    continue;
                }
                heap_push(
                    open_heap,
                    &mut heap_len,
                    OpenNode {
                        loc_idx: edge.to_loc,
                        arrival: NonMax::new(succ_arrival).unwrap(),
                        came_from: current.arrival,
                        edge_idx: edge_idx as u8,
                        modes: mode_overlap,
                        g,
                        f,
                    },
                )?;
            }
        }
    }

    Err(PathFindError::NoPathFound)
}

// The edge back from an arrival at the location: its direction is the arrival's
fn arrival_edge(loc_idx: u16, arrival: u16) -> &'static LocPixEdge {
    let first = FIRST_ARRIVAL[loc_idx as usize];
    &CONFIG.cfg.loc_pix_nodes[loc_idx as usize].edges[usize::from(arrival - first)]
}

// Follows came_from back from the arrival at the goal, into path_buf in path
// order
fn reconstruct_path(
    came_from: &[CameFrom],
    goal_loc_idx: u16,
    goal_arrival: u16,
    path_buf: &mut [LocPixEdgeDirected],
) -> Result<usize, PathFindError> {
    let loc_nodes = CONFIG.cfg.loc_pix_nodes;
    let mut len = 0;
    let mut push = |from_loc, from_pix| {
        let entry = path_buf.get_mut(len).ok_or(PathFindError::OutOfMemory)?;
        *entry = LocPixEdgeDirected { from_loc, from_pix };
        len += 1;
        Ok(())
    };

    let mut loc_idx = goal_loc_idx;
    let mut arrival = Some(goal_arrival);
    // The pixel the path leaves the location at, none at the goal (arrives)
    let mut leaves_at = None;
    while let Some(cur_arrival) = arrival {
        let prev_loc_idx = arrival_edge(loc_idx, cur_arrival).to_loc;
        let way_in = came_from[cur_arrival as usize];
        let taken = &loc_nodes[prev_loc_idx as usize].edges[way_in.edge_idx as usize];
        push(loc_idx, leaves_at.unwrap_or(taken.to_pix))?;
        leaves_at = Some(taken.from_pix);
        loc_idx = prev_loc_idx;
        arrival = way_in.arrival.as_option();
    }
    // The start
    push(loc_idx, leaves_at.unwrap_or_default())?;

    path_buf[..len].reverse();
    Ok(len)
}

// The directions of the location's edges back to from_loc_idx
fn reverse_dirs(loc: &'static LocPixNode, from_loc_idx: u16) -> impl Iterator<Item = u16> {
    loc.edges
        .iter()
        .filter(move |edge| edge.to_loc == from_loc_idx)
        .map(|edge| edge.dir)
}

// No U-turn (outgoing direction differs from incoming), and no switch to
// another track set
fn is_track_compatible(incoming_dir: u16, outgoing_dir: u16) -> bool {
    incoming_dir & outgoing_dir == 0 && track_set(incoming_dir) == track_set(outgoing_dir)
}

// The track set of a direction: its group of 4 direction bits
fn track_set(dir: u16) -> u32 {
    dir.trailing_zeros() / 4
}

struct LocPixEdgeStep {
    to_loc: u16,
    from_pix: u16,
    to_pix: u16,
    dir: u16,
}

/// Moves one random step along the tracks from the location, updating the
/// location, direction and allowed modes. The pixels stepped from and to.
pub fn do_random_step_from_pixel_location(
    cur_loc_idx: &mut u16,
    cur_dir_opt: &mut NonMax<u16>,
    modes: &mut u8,
    rng: &mut Rng,
) -> Option<(u16, u16)> {
    let loc_nodes = CONFIG.cfg.loc_pix_nodes;
    let cur_loc = &loc_nodes[*cur_loc_idx as usize];

    let valid_edges: heapless::Vec<LocPixEdgeStep, 10> = cur_loc
        .edges
        .iter()
        .filter_map(|edge| {
            let succ_loc = &loc_nodes[edge.to_loc as usize];
            if *modes & succ_loc.modes == 0 {
                return None;
            }
            let is_compatible = cur_dir_opt
                .as_option()
                .is_none_or(|cur_dir| is_track_compatible(cur_dir, edge.dir));
            if !is_compatible {
                return None;
            }
            reverse_dirs(succ_loc, *cur_loc_idx)
                .next()
                .map(|succ_rev_dir| LocPixEdgeStep {
                    to_loc: edge.to_loc,
                    from_pix: edge.from_pix,
                    to_pix: edge.to_pix,
                    dir: succ_rev_dir,
                })
        })
        .collect();

    if valid_edges.is_empty() {
        return None;
    }
    let chosen_edge = &valid_edges[rng.random() as usize % valid_edges.len()];
    *cur_dir_opt = NonMax::new(chosen_edge.dir).unwrap();
    *cur_loc_idx = chosen_edge.to_loc;
    *modes &= loc_nodes[chosen_edge.to_loc as usize].modes & cur_loc.modes;
    Some((chosen_edge.from_pix, chosen_edge.to_pix))
}

// Binary min-heap by f, in heap[..heap_len]
fn heap_push(
    heap: &mut [OpenNode],
    heap_len: &mut usize,
    node: OpenNode,
) -> Result<(), PathFindError> {
    if *heap_len >= heap.len() {
        return Err(PathFindError::OutOfMemory);
    }

    let mut i = *heap_len;
    heap[i] = node;
    *heap_len += 1;

    while i > 0 {
        let p = (i - 1) >> 1;
        if heap[p].f <= heap[i].f {
            break;
        }
        heap.swap(p, i);
        i = p;
    }
    Ok(())
}

fn heap_pop(heap: &mut [OpenNode], heap_len: &mut usize) -> OpenNode {
    let root = heap[0];
    *heap_len -= 1;
    heap[0] = heap[*heap_len];

    let mut i = 0;
    loop {
        let l = i * 2 + 1;
        let r = l + 1;
        if l >= *heap_len {
            break;
        }
        let c = if r < *heap_len && heap[r].f < heap[l].f {
            r
        } else {
            l
        };
        if heap[i].f <= heap[c].f {
            break;
        }
        heap.swap(i, c);
        i = c;
    }
    root
}
