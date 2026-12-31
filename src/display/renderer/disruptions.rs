// Disruptions: the pixels of the affected track section (or the direction at
// a stop), and their color
use alloc::{format, string::String, vec, vec::Vec};
use rgb::RGB8;
use smart_leds::colors::BLACK;

use super::{color::full_color, is_line_enabled, line_config, stop_location};
use crate::{
    config::CONFIG,
    display::path_find::{LocPixEdgeDirected, PathFindError, PathFinder, line_mask},
    net::ws_client::client_proto::{DeviceConfig, DisruptionFilter, DisruptionType, Line},
    store::{
        app_settings,
        transit_data::{self, Disruption},
    },
    trace,
    util::{NonMax, rgb8_from_packed},
};

const MAX_PATH_LEN: usize = 64;
const MAX_OPEN_NODES: usize = 128;

type DisruptionPathFinder = PathFinder<MAX_OPEN_NODES, MAX_PATH_LEN>;

/// For the frame starting at the Unix time.
pub async fn render_disruptions(frame_unix_ms: u64) {
    let mut store_guard = transit_data::get_mut().await;
    let Some(store) = store_guard.as_mut() else {
        return;
    };

    let config = app_settings::persist::get_settings().await.config;
    let data = &store.data;
    let stop_locations = &data.stop_locations;
    let rendered_disruptions = &mut store.state.renderer_out.disruptions;
    let mut path_finder = DisruptionPathFinder::new();

    let mut num_disruptions_available: u32 = 0;
    let mut num_disruptions_visible: u32 = 0;

    for (disruption_idx, disruption) in data.disruptions.iter().enumerate() {
        // Turned off, unless rendered below
        let prev_rendered = rendered_disruptions[disruption_idx].clone();
        let rendered = &mut rendered_disruptions[disruption_idx];
        rendered.prev_rgb = rendered.cur_rgb;
        rendered.cur_rgb = BLACK;
        rendered.last_updated_unix_ms = frame_unix_ms;
        num_disruptions_available += 1;

        let Some((pixels, rgb)) = render_disruption(
            disruption_idx,
            disruption,
            &data.feed_source,
            &data.lines,
            stop_locations,
            &config,
            &mut path_finder,
        ) else {
            continue;
        };

        if pixels != prev_rendered.pixels || rgb != prev_rendered.cur_rgb {
            rendered.prev_rgb = prev_rendered.cur_rgb;
            rendered.cur_rgb = rgb;
            rendered.pixels = pixels;
            rendered.last_updated_unix_ms = frame_unix_ms;
        } else {
            *rendered = prev_rendered;
        }
        num_disruptions_visible += 1;
    }

    store.stats.num_disruptions_available = num_disruptions_available;
    store.stats.num_disruptions_visible = num_disruptions_visible;
    store.state.rendered_state.disruptions_render_pending = false;
}

/// The disruption's pixels and color. None if it isn't shown (filtered,
/// disabled line) or its data is malformed.
fn render_disruption(
    disruption_idx: usize,
    disruption: &Disruption,
    feed_source: &str,
    lines: &[Line],
    stop_locations: &[NonMax<u16>],
    config: &DeviceConfig,
    path_finder: &mut DisruptionPathFinder,
) -> Option<(Vec<u16>, RGB8)> {
    let line_id = disruption.line_id;
    let Some(line) = lines.get(usize::from(line_id)) else {
        trace::err!(
            "Disruption {} references invalid line ID {} (malformed)",
            disruption_idx,
            line_id
        );
        return None;
    };
    let Some(line_config) = line_config(config, line) else {
        trace::err!(
            "Disruption {} line ID {} name '{}' has no line config",
            disruption_idx,
            line_id,
            line.name
        );
        return None;
    };
    if !is_line_enabled(line_config) {
        return None;
    }

    let is_suspended = disruption.kind == DisruptionType::Suspended;
    let color = rgb8_from_packed(if is_suspended {
        config.disruption_primary_color_rgb8
    } else {
        config.disruption_secondary_color_rgb8
    });
    // At full intensity: the painter applies the disruption brightness
    let rgb = full_color(color, config.color_temperature_shift);

    let from_stop_id = disruption.from_stop_id;
    if !is_shown_by_filter(
        config.disruption_filter,
        disruption.kind,
        disruption.affects_all_lines,
    ) {
        return None;
    }

    let Some(from_loc_id) = stop_location(stop_locations, from_stop_id as usize) else {
        trace::err!(
            "Disruption {} references invalid FROM stop ID {} (malformed)",
            disruption_idx,
            from_stop_id
        );
        return None;
    };
    let to_loc_id =
        optional_stop_location(disruption_idx, stop_locations, disruption.to_stop_id, "TO")?;
    let via_loc_id = optional_stop_location(
        disruption_idx,
        stop_locations,
        disruption.via_stop_id,
        "VIA",
    )?;

    let search = PathSearch {
        disruption_idx,
        disruption,
        feed_source,
        line_name: &line.name,
        line: line_mask(&line.name),
    };
    let pixels = match to_loc_id {
        // Between two stops
        Some(to_loc_id) => {
            section_pixels(&search, path_finder, from_loc_id, via_loc_id, to_loc_id)?
        }
        // At one stop, in a direction
        None => vec![direction_pixel(
            &search,
            path_finder,
            stop_locations,
            from_loc_id,
        )?],
    };
    Some((pixels, rgb))
}

fn is_shown_by_filter(
    filter: i32,
    disruption_type: DisruptionType,
    affects_all_lines: bool,
) -> bool {
    let is_suspended = disruption_type == DisruptionType::Suspended;
    match DisruptionFilter::try_from(filter) {
        // Severe: no alternative (all lines affected), and more than minor delays
        Ok(DisruptionFilter::Severe) => {
            affects_all_lines && disruption_type != DisruptionType::MinorDelays
        }
        Ok(DisruptionFilter::NoServiceSevere) => affects_all_lines && is_suspended,
        Ok(DisruptionFilter::NoServiceAll) => is_suspended,
        _ => true,
    }
}

/// The location of an optional stop: Some(None) if the stop isn't given, None
/// if it has no location (malformed).
fn optional_stop_location(
    disruption_idx: usize,
    stop_locations: &[NonMax<u16>],
    stop_id: Option<u16>,
    stop_kind: &str,
) -> Option<Option<u16>> {
    let Some(stop_id) = stop_id else {
        return Some(None);
    };
    let location = stop_location(stop_locations, stop_id as usize);
    if location.is_none() {
        trace::err!(
            "Disruption {} references invalid {} stop ID {} (malformed)",
            disruption_idx,
            stop_kind,
            stop_id
        );
        return None;
    }
    Some(location)
}

// A disruption's path searches, on the edges for its line
struct PathSearch<'a> {
    disruption_idx: usize,
    disruption: &'a Disruption,
    feed_source: &'a str,
    line_name: &'a str,
    line: u32,
}

impl PathSearch<'_> {
    fn find<'p>(
        &self,
        path_finder: &'p mut DisruptionPathFinder,
        search_kind: &str,
        from_loc_id: u16,
        via_loc_id: Option<u16>,
        to_loc_id: u16,
    ) -> Option<&'p [LocPixEdgeDirected]> {
        let error = match path_finder.find(from_loc_id, via_loc_id, to_loc_id, self.line) {
            Ok(path) => return Some(path),
            Err(error) => error,
        };
        self.report(search_kind, from_loc_id, via_loc_id, to_loc_id, error);
        None
    }

    // All it takes to repeat the search on the product's map (the device info
    // has the product and firmware), also after the disruption has ended
    fn report(
        &self,
        search_kind: &str,
        from_loc_id: u16,
        via_loc_id: Option<u16>,
        to_loc_id: u16,
        error: PathFindError,
    ) {
        let disruption = self.disruption;
        trace::err!(
            "Disruption {} (ID {}, {} {}, line mask {}, {}, feed {}): no {} found from {} via {} to {} ({})",
            self.disruption_idx,
            disruption.disruption_id,
            self.line_name,
            disruption.kind.as_str_name(),
            self.line,
            if disruption.bidirectional {
                "both ways"
            } else {
                "one way"
            },
            self.feed_source,
            search_kind,
            loc_text(Some(from_loc_id)),
            loc_text(via_loc_id),
            loc_text(Some(to_loc_id)),
            error
        );
    }
}

// The location's ID and coordinates, "none" if not given
fn loc_text(loc_id: Option<u16>) -> String {
    let Some(loc_id) = loc_id else {
        return "none".into();
    };
    let loc = &CONFIG.cfg.loc_pix_nodes[loc_id as usize];
    format!("loc ID {} at ({}, {})", loc_id, loc.lat_e7, loc.lng_e7)
}

// The pixels of the track section, in both directions if bidirectional
fn section_pixels(
    search: &PathSearch,
    path_finder: &mut DisruptionPathFinder,
    from_loc_id: u16,
    via_loc_id: Option<u16>,
    to_loc_id: u16,
) -> Option<Vec<u16>> {
    let path = search.find(path_finder, "path", from_loc_id, via_loc_id, to_loc_id)?;
    let mut pixels: Vec<u16> = path.iter().map(|edge| edge.from_pix).collect();
    if !search.disruption.bidirectional {
        return Some(pixels);
    }

    let path = search.find(
        path_finder,
        "reverse path",
        to_loc_id,
        via_loc_id,
        from_loc_id,
    )?;
    for edge in path {
        if !pixels.contains(&edge.from_pix) {
            pixels.push(edge.from_pix);
        }
    }
    Some(pixels)
}

// The pixel at the stop, toward the direction hint stop (or from it)
fn direction_pixel(
    search: &PathSearch,
    path_finder: &mut DisruptionPathFinder,
    stop_locations: &[NonMax<u16>],
    from_loc_id: u16,
) -> Option<u16> {
    let disruption_idx = search.disruption_idx;
    let hint_to = search.disruption.direction_hint_to_stop_id;
    let hint_from = search.disruption.direction_hint_from_stop_id;
    let Some(hint_stop_id) = hint_to.or(hint_from) else {
        trace::err!(
            "Disruption {} has no valid direction hint stop ID (malformed)",
            disruption_idx
        );
        return None;
    };
    let Some(hint_loc_id) = stop_location(stop_locations, hint_stop_id as usize) else {
        trace::err!(
            "Disruption {} references invalid direction stop ID {} (malformed)",
            disruption_idx,
            hint_stop_id
        );
        return None;
    };

    let path = if hint_to.is_some() {
        search.find(
            path_finder,
            "path to the direction stop",
            from_loc_id,
            None,
            hint_loc_id,
        )
    } else {
        search.find(
            path_finder,
            "path from the direction stop",
            hint_loc_id,
            None,
            from_loc_id,
        )
    }?;
    Some(path[0].from_pix)
}
