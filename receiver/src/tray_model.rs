//! What `phonecam tray` shows, as plain functions (tested on any OS): the
//! icon per state, the menu, notification text.
use crate::desktop::{tray_line, Indicator, Quality, Settings, SettingsChange, SIZES};
use crate::status::StatusSnapshot;

/// Smoothing choices in the tray menu, seconds.
pub const SMOOTH_PRESETS: [f32; 5] = [0.5, 1.0, 2.0, 3.0, 5.0];

/// What the tray knows (one value, replaced each poll: boxing buys nothing).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum TrayState {
    /// The daemon does not answer.
    Off,
    /// Status, and the saved settings `(settings, pending, pinned)` when the
    /// daemon has them.
    Ready(StatusSnapshot, Option<(Settings, bool, Vec<String>)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconState {
    Off,
    Idle,
    Starting,
    Live,
    Problem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Pair,
    Status,
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MenuItem {
    Label(String),
    Separator,
    Radio {
        group: &'static str,
        label: String,
        checked: bool,
        change: SettingsChange,
    },
    Check {
        label: String,
        checked: bool,
        change: SettingsChange,
    },
    Submenu(String, Vec<MenuItem>),
    Action(TrayAction, String),
}

/// The icon for the tray's state; a daemon without `indicator` shows Idle.
pub fn icon_state(t: &TrayState) -> IconState {
    match t {
        TrayState::Off => IconState::Off,
        TrayState::Ready(s, _) => match s.indicator {
            Some(Indicator::Live) => IconState::Live,
            Some(Indicator::Starting) => IconState::Starting,
            Some(Indicator::Problem) => IconState::Problem,
            Some(Indicator::Idle) | None => IconState::Idle,
        },
    }
}

/// A `size`×`size` camera glyph as ARGB32 in network byte order (what
/// StatusNotifierItem pixmaps are): Live adds a red dot, Starting an amber
/// one, Problem a warning mark; Off is dimmed and struck through.
pub fn icon_argb(state: IconState, size: u32) -> Vec<u8> {
    const BODY: [u8; 3] = [0xe8, 0xe8, 0xe8];
    const RED: [u8; 3] = [0xe5, 0x39, 0x35];
    const AMBER: [u8; 3] = [0xff, 0xb3, 0x00];
    const WARN: [u8; 3] = [0xfd, 0xd8, 0x35];
    const DARK: [u8; 3] = [0x21, 0x21, 0x21];
    let n = size as f32;
    let mut px = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            // Pixel centre in 0..1.
            let (u, v) = ((x as f32 + 0.5) / n, (y as f32 + 0.5) / n);
            let body = (0.06..=0.66).contains(&u) && (0.30..=0.80).contains(&v);
            // The lens hood: a trapezoid widening to the right.
            let half = 0.10 + (u - 0.66) * 0.75;
            let hood = (0.66..=0.94).contains(&u) && (v - 0.55).abs() <= half;
            let mut c: Option<([u8; 3], u8)> = (body || hood).then_some((BODY, 0xff));
            let dot = |r: f32| ((u - 0.78).powi(2) + (v - 0.22).powi(2)).sqrt() <= r;
            match state {
                IconState::Off => {
                    if c.is_some() {
                        c = Some((BODY, 0x70));
                    }
                    if (u - v).abs() <= 0.07 {
                        c = Some((BODY, 0xff));
                    }
                }
                IconState::Live if dot(0.2) => c = Some((RED, 0xff)),
                IconState::Starting if dot(0.2) => c = Some((AMBER, 0xff)),
                IconState::Problem if dot(0.22) => {
                    let bar = (u - 0.78).abs() <= 0.04 && (0.08..=0.36).contains(&v);
                    c = Some((if bar { DARK } else { WARN }, 0xff));
                }
                _ => {}
            }
            if let Some((rgb, a)) = c {
                let i = ((y * size + x) * 4) as usize;
                px[i..i + 4].copy_from_slice(&[a, rgb[0], rgb[1], rgb[2]]);
            }
        }
    }
    px
}

fn smooth_label(s: f32) -> String {
    format!("{s:.1} s")
}

/// The tray menu (see the tests for its layout).
pub fn menu(t: &TrayState) -> Vec<MenuItem> {
    let mut m = Vec::new();
    match t {
        TrayState::Off => m.push(MenuItem::Label("phonecam is not running".into())),
        TrayState::Ready(snap, settings) => {
            m.push(MenuItem::Label(tray_line(snap)));
            if let Some((s, _, _)) = settings {
                m.push(MenuItem::Separator);
                m.extend(settings_items(s));
            }
        }
    }
    m.push(MenuItem::Separator);
    m.push(MenuItem::Action(TrayAction::Pair, "Pair…".into()));
    m.push(MenuItem::Action(TrayAction::Status, "Status".into()));
    m.push(MenuItem::Action(TrayAction::Quit, "Quit tray".into()));
    m
}

fn settings_items(s: &Settings) -> Vec<MenuItem> {
    let radio = |group, label: String, checked, change| MenuItem::Radio {
        group,
        label,
        checked,
        change,
    };
    let sizes = SIZES
        .iter()
        .map(|&(w, h)| {
            let change = SettingsChange {
                size: Some((w, h)),
                ..Default::default()
            };
            radio("size", format!("{w} × {h}"), s.size == (w, h), change)
        })
        .collect();
    let mut smooth: Vec<f32> = SMOOTH_PRESETS.to_vec();
    if !smooth.iter().any(|p| (p - s.smooth_s).abs() < 0.05) {
        smooth.push(s.smooth_s);
        smooth.sort_by(f32::total_cmp);
    }
    let smooth = smooth
        .into_iter()
        .map(|v| {
            let change = SettingsChange {
                smooth_s: Some(v),
                ..Default::default()
            };
            radio(
                "smoothing",
                smooth_label(v),
                (v - s.smooth_s).abs() < 0.05,
                change,
            )
        })
        .collect();
    let quality = [
        (Quality::Lower, "Lower"),
        (Quality::Normal, "Normal"),
        (Quality::High, "High"),
    ]
    .into_iter()
    .map(|(q, label)| {
        let change = SettingsChange {
            quality: Some(q),
            ..Default::default()
        };
        radio("quality", label.into(), s.quality == q, change)
    })
    .collect();
    vec![
        MenuItem::Submenu("Picture size".into(), sizes),
        MenuItem::Check {
            label: "Keep the picture level".into(),
            checked: s.level,
            change: SettingsChange {
                level: Some(!s.level),
                ..Default::default()
            },
        },
        MenuItem::Submenu("Smoothing".into(), smooth),
        MenuItem::Submenu("Quality".into(), quality),
    ]
}

/// Notification text with markup characters removed (servers may render
/// a subset of HTML; the phone name comes from the phone).
pub fn notification_body(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '<' | '>' | '&'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            size: (1920, 1080),
            level: false,
            smooth_s: 2.0,
            quality: Quality::High,
            phone: String::new(),
        }
    }

    fn ready(s: Settings) -> TrayState {
        let snap = StatusSnapshot {
            paired: true,
            phone: Some("Pixel".into()),
            connection: "connected".into(),
            indicator: Some(Indicator::Idle),
            ..Default::default()
        };
        TrayState::Ready(snap, Some((s, false, vec![])))
    }

    fn actions() -> Vec<MenuItem> {
        vec![
            MenuItem::Action(TrayAction::Pair, "Pair…".into()),
            MenuItem::Action(TrayAction::Status, "Status".into()),
            MenuItem::Action(TrayAction::Quit, "Quit tray".into()),
        ]
    }

    fn sub<'a>(m: &'a [MenuItem], name: &str) -> &'a [MenuItem] {
        m.iter()
            .find_map(|i| match i {
                MenuItem::Submenu(n, items) if n == name => Some(items.as_slice()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no submenu {name}"))
    }

    fn checked(items: &[MenuItem]) -> Vec<String> {
        items
            .iter()
            .filter_map(|i| match i {
                MenuItem::Radio {
                    label,
                    checked: true,
                    ..
                } => Some(label.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn off_menu_has_only_label_and_actions() {
        let mut want = vec![
            MenuItem::Label("phonecam is not running".into()),
            MenuItem::Separator,
        ];
        want.extend(actions());
        assert_eq!(menu(&TrayState::Off), want);
    }

    #[test]
    fn ready_menu_order_and_checks() {
        let m = menu(&ready(settings()));
        assert_eq!(m[0], MenuItem::Label("Pixel – ready".into()));
        assert_eq!(m[1], MenuItem::Separator);
        assert!(matches!(&m[2], MenuItem::Submenu(n, _) if n == "Picture size"));
        assert!(
            matches!(&m[3], MenuItem::Check { label, checked: false, .. } if label == "Keep the picture level")
        );
        assert!(matches!(&m[4], MenuItem::Submenu(n, _) if n == "Smoothing"));
        assert!(matches!(&m[5], MenuItem::Submenu(n, _) if n == "Quality"));
        assert_eq!(m[6], MenuItem::Separator);
        assert_eq!(m[7..], actions()[..]);
        assert_eq!(checked(sub(&m, "Picture size")), ["1920 × 1080"]);
        assert_eq!(sub(&m, "Picture size").len(), 2);
        assert_eq!(checked(sub(&m, "Smoothing")), ["2.0 s"]);
        assert_eq!(sub(&m, "Smoothing").len(), 5);
        assert_eq!(checked(sub(&m, "Quality")), ["High"]);
        assert_eq!(sub(&m, "Quality").len(), 3);
    }

    #[test]
    fn smoothing_adds_custom_value() {
        let m = menu(&ready(Settings {
            smooth_s: 1.7,
            ..settings()
        }));
        let s = sub(&m, "Smoothing");
        assert_eq!(s.len(), 6);
        assert_eq!(checked(s), ["1.7 s"]);
    }

    #[test]
    fn radio_changes_carry_one_field() {
        let m = menu(&ready(Settings {
            size: SIZES[0],
            ..settings()
        }));
        let MenuItem::Radio { change, .. } = &sub(&m, "Picture size")[1] else {
            panic!()
        };
        assert_eq!(
            change,
            &SettingsChange {
                size: Some((1920, 1080)),
                ..Default::default()
            }
        );
        let MenuItem::Check { change, .. } = &m[3] else {
            panic!()
        };
        assert_eq!(
            change,
            &SettingsChange {
                level: Some(true),
                ..Default::default()
            }
        );
    }

    #[test]
    fn icon_states_from_indicator() {
        assert_eq!(icon_state(&TrayState::Off), IconState::Off);
        for (i, want) in [
            (Some(Indicator::Live), IconState::Live),
            (Some(Indicator::Starting), IconState::Starting),
            (Some(Indicator::Idle), IconState::Idle),
            (Some(Indicator::Problem), IconState::Problem),
            (None, IconState::Idle),
        ] {
            let snap = StatusSnapshot {
                indicator: i,
                ..Default::default()
            };
            assert_eq!(icon_state(&TrayState::Ready(snap, None)), want, "{i:?}");
        }
    }

    #[test]
    fn icons_differ_per_state() {
        let all = [
            IconState::Off,
            IconState::Idle,
            IconState::Starting,
            IconState::Live,
            IconState::Problem,
        ]
        .map(|s| icon_argb(s, 22));
        for (i, a) in all.iter().enumerate() {
            assert_eq!(a.len(), 22 * 22 * 4);
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn notification_body_is_plain() {
        assert_eq!(notification_body("<b>A&B</b>"), "bAB/b");
    }
}
