//! The cat's state machine — pure, with no platform dependencies.
//!
//! Rules kept on purpose:
//!  * the cat chases the last known mouse position, moving at most
//!    `speed` pixels per tick (10 px every 100 ms);
//!  * it stops at `IDLE_STOP_DISTANCE` (48 px) from the cursor and enters `idle()`;
//!  * `idle_time` is never reset to zero, only decremented — that is what
//!    produces the "alert" (startled pose) before it runs again;
//!  * once stopped, there is a random chance (~1/200 per tick) of
//!    dozing off or scratching itself.

use crate::sound::Sound;
use crate::sprites::{Anim, Cell};

/// Distance (px) at which the cat considers it has "arrived" at the cursor.
pub const IDLE_STOP_DISTANCE: f64 = 48.0;

/// Ticks with the mouth open during a meow.
const MEOW_TICKS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Usable area (Windows virtual screen, already inset by the sprite radius).
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

/// Speed of the mouse, compared to the cat's.
const PREY_SPEED: f64 = 1.1;

/// The mouse the cat runs after while roaming.
#[derive(Clone, Copy, Debug)]
pub struct Prey {
    pub pos: Point,
    /// -1 runs left, 1 runs right.
    pub dir: f64,
    pub frame: u32,
}

/// Falling, in px at 100% scale: acceleration (px/s²) and top speed (px/s).
const GRAVITY: f64 = 1700.0;
const MAX_FALL: f64 = 1200.0;
/// Part of the sideways speed kept after touching a side of the screen.
const BOUNCE: f64 = 0.25;

/// xorshift64* — enough randomness for "occasionally nap",
/// without pulling in the `rand` crate.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

pub struct Cat {
    /// Cat center, in physical pixels.
    pub pos: Point,
    /// Last known cursor position.
    pub mouse: Point,
    pub speed: f64,
    pub frame_count: u32,
    pub idle_time: u32,
    pub idle_anim: Option<Anim>,
    pub idle_anim_frame: u32,
    pub force_sleep: bool,
    pub nudge: bool,
    pub grabbing: bool,
    pub grab_stop: bool,
    /// Wander between random spots (kept in `mouse`) instead of chasing the cursor.
    pub roam: bool,
    /// Sound to make now; the window plays it and clears it.
    pub sound: Option<Sound>,
    /// Ticks left with the mouth open.
    mouth: u32,
    pub prey: Option<Prey>,
    /// Nobody is using the computer: naps last until somebody is back.
    away: bool,
    /// The target is a spot on a window: go exactly there, not just near.
    pub perched: bool,
    /// Its paws are on that window: it moves with it and falls without it.
    standing: bool,
    /// The cat would like to climb a window; the window code looks for one.
    pub seek_perch: bool,
    /// Speed (px/s) while in the air: dropped, thrown, or its window is gone.
    pub falling: Option<Point>,
    /// Spritesheet cell to draw right now.
    pub cell: Cell,
    rng: Rng,
}

impl Cat {
    pub fn new(pos: Point, mouse: Point, speed: f64, seed: u64) -> Self {
        Self {
            pos,
            mouse,
            speed,
            frame_count: 0,
            idle_time: 0,
            idle_anim: None,
            idle_anim_frame: 0,
            force_sleep: false,
            nudge: false,
            grabbing: false,
            grab_stop: true,
            roam: false,
            sound: None,
            mouth: 0,
            prey: None,
            away: false,
            perched: false,
            standing: false,
            seek_perch: false,
            falling: None,
            cell: Anim::Idle.cells()[0],
            rng: Rng::new(seed),
        }
    }

    fn reset_idle_animation(&mut self) {
        self.idle_anim = None;
        self.idle_anim_frame = 0;
    }

    /// One loop tick (~100 ms). Updates `cell` and `pos`.
    pub fn tick(&mut self, bounds: Bounds) {
        self.frame_count = self.frame_count.wrapping_add(1);
        self.mouth = self.mouth.saturating_sub(1);
        self.run_prey(bounds);

        if self.grabbing {
            // While the user drags, the cat chases nothing.
            if self.grab_stop {
                self.cell = Anim::Alert.cells()[0];
            }
            return;
        }

        if self.falling.is_some() {
            self.cell = Anim::ScratchWallN.cell(self.frame_count);
            return;
        }

        if self.roam && !self.force_sleep {
            // The usable area can shrink (monitor unplugged): keep the target reachable.
            self.mouse.x = self.mouse.x.clamp(bounds.min_x, bounds.max_x);
            self.mouse.y = self.mouse.y.clamp(bounds.min_y, bounds.max_y);
        }

        let dx = self.pos.x - self.mouse.x;
        let dy = self.pos.y - self.mouse.y;
        let dist = (dx * dx + dy * dy).sqrt();

        // Already asleep and the cursor is still "on" the cat: it stops moving.
        if self.force_sleep && dx.abs() < self.speed && dy.abs() < self.speed {
            self.pos = self.mouse;
            self.idle(bounds);
            return;
        }

        let near = !self.perched && dist < IDLE_STOP_DISTANCE;
        if (dist < self.speed || near) && !self.force_sleep {
            if self.perched {
                self.pos = self.mouse;
                self.standing = true;
            }
            self.idle(bounds);
            // Sitting awake: a meow every ~3 minutes on average.
            if self.idle_anim.is_none() && self.rng.next().is_multiple_of(1800) {
                self.meow();
            }
            if self.roam && self.idle_anim.is_none() && !self.away {
                self.next_roam_move(bounds);
            }
            return;
        }

        self.reset_idle_animation();

        if self.idle_time > 1 {
            // Alert pose before dashing off.
            self.cell = Anim::Alert.cells()[0];
            self.idle_time = self.idle_time.min(7) - 1;
            return;
        }

        // `dist` is always >= speed here, so normalization is safe.
        let (nx, ny) = (dx / dist, dy / dist);
        self.cell = direction(nx, ny).cell(self.frame_count);

        self.pos.x -= nx * self.speed;
        self.pos.y -= ny * self.speed;
        self.pos.x = self.pos.x.clamp(bounds.min_x, bounds.max_x);
        self.pos.y = self.pos.y.clamp(bounds.min_y, bounds.max_y);
    }

    fn meow(&mut self) {
        self.sound = Some(Sound::Meow);
        self.mouth = MEOW_TICKS;
    }

    /// Sitting while roaming: sometimes a mouse shows up, sometimes the cat
    /// goes for a stroll or climbs a window.
    fn next_roam_move(&mut self, bounds: Bounds) {
        if self.prey.is_some() {
            return;
        }
        if !self.perched && self.rng.next().is_multiple_of(900) {
            // It runs towards the farther side, starting next to the cat.
            let dir = if self.pos.x * 2.0 > bounds.min_x + bounds.max_x {
                -1.0
            } else {
                1.0
            };
            let pos = Point::new(self.pos.x + dir * self.speed * 6.4, self.pos.y);
            self.prey = Some(Prey { pos, dir, frame: 0 });
        } else if self.rng.next().is_multiple_of(40) {
            // On a window it tends to stay there, walking along the edge.
            let odds = if self.perched { 4 } else { 1 };
            if self.rng.next() % 6 < odds {
                self.seek_perch = true;
            } else {
                self.leave_perch();
                self.pick_roam_target();
            }
        }
    }

    /// The mouse is a bit faster than the cat and leaves through the side.
    fn run_prey(&mut self, bounds: Bounds) {
        let Some(prey) = self.prey.as_mut() else {
            return;
        };
        prey.pos.x += prey.dir * self.speed * PREY_SPEED;
        prey.frame += 1;
        let pos = prey.pos;
        if !self.force_sleep && !self.grabbing {
            self.mouse = pos;
        }
        if pos.x <= bounds.min_x || pos.x >= bounds.max_x {
            self.prey = None;
        }
    }

    /// Where the mouse is, `t` (0 to 1) of the way through its last step.
    pub fn prey_at(&self, t: f64) -> Option<Prey> {
        let mut prey = self.prey?;
        prey.pos.x -= prey.dir * self.speed * PREY_SPEED * (1.0 - t);
        Some(prey)
    }

    /// Random number for the window code (which spot to climb to).
    pub fn random(&mut self) -> u64 {
        self.rng.next()
    }

    fn leave_perch(&mut self) {
        self.perched = false;
        self.standing = false;
        self.seek_perch = false;
    }

    /// Where the target on the window is now, or `None` when it is gone. A
    /// cat standing there moves along with the window, or falls.
    pub fn set_perch(&mut self, spot: Option<Point>) {
        match spot {
            Some(spot) => {
                if self.standing {
                    self.pos.x += spot.x - self.mouse.x;
                    self.pos.y += spot.y - self.mouse.y;
                }
                self.mouse = spot;
            }
            None => {
                if self.standing {
                    self.fall(Point::new(0.0, 0.0));
                }
                self.leave_perch();
                self.mouse = self.pos;
            }
        }
    }

    pub fn fall(&mut self, speed: Point) {
        self.reset_idle_animation();
        self.falling = Some(speed);
    }

    /// Moves a falling cat for `dt` seconds. It bounces softly off the sides; where
    /// it lands is up to the window code.
    pub fn fall_step(&mut self, dt: f64, scale: f64, bounds: Bounds) {
        let Some(v) = self.falling.as_mut() else {
            return;
        };
        v.y = (v.y + GRAVITY * scale * dt).min(MAX_FALL * scale);
        self.pos.x += v.x * dt;
        self.pos.y += v.y * dt;
        if self.pos.x < bounds.min_x || self.pos.x > bounds.max_x {
            v.x *= -BOUNCE;
            self.pos.x = self.pos.x.clamp(bounds.min_x, bounds.max_x);
        }
        if self.pos.y < bounds.min_y {
            self.pos.y = bounds.min_y;
            v.y = v.y.max(0.0);
        }
    }

    pub fn land(&mut self, at: Point, perched: bool) {
        self.falling = None;
        self.pos = at;
        self.mouse = at;
        self.perched = perched;
        self.standing = perched;
    }

    pub fn set_away(&mut self, away: bool) {
        if self.away && !away && !self.force_sleep && self.idle_anim == Some(Anim::Sleeping) {
            self.reset_idle_animation();
            self.sound = Some(Sound::Wake);
        }
        self.away = away;
    }

    pub fn toggle_roam(&mut self) {
        self.roam = !self.roam;
        self.mouse = self.pos;
        self.prey = None;
        self.falling = None;
        self.leave_perch();
    }

    /// Next stroll: one of the 8 directions, 10 to 35 steps away.
    fn pick_roam_target(&mut self) {
        let angle = (self.rng.next() % 8) as f64 * std::f64::consts::FRAC_PI_4;
        let length = (10 + self.rng.next() % 26) as f64 * self.speed;
        self.mouse.x = self.pos.x + angle.cos() * length;
        self.mouse.y = self.pos.y + angle.sin() * length;
    }

    fn idle(&mut self, bounds: Bounds) {
        self.idle_time += 1;

        if self.idle_time > 10 && self.idle_anim.is_none() && self.rng.next().is_multiple_of(200) {
            let mut options = vec![Anim::Sleeping, Anim::ScratchSelf];
            if self.pos.x < bounds.min_x + 32.0 {
                options.push(Anim::ScratchWallW);
            }
            if self.pos.y < bounds.min_y + 32.0 {
                options.push(Anim::ScratchWallN);
            }
            if self.pos.x > bounds.max_x - 32.0 {
                options.push(Anim::ScratchWallE);
            }
            if self.pos.y > bounds.max_y - 32.0 {
                options.push(Anim::ScratchWallS);
            }
            let pick = (self.rng.next() as usize) % options.len();
            self.idle_anim = Some(options[pick]);
        }

        if self.force_sleep || (self.away && self.idle_anim.is_none()) {
            self.idle_anim = Some(Anim::Sleeping);
        }

        match self.idle_anim {
            Some(Anim::Sleeping) => {
                if self.nudge {
                    self.nudge = false;
                    self.reset_idle_animation();
                }
                if self.idle_anim_frame < 8 {
                    self.cell = Anim::Tired.cells()[0];
                } else {
                    self.cell = Anim::Sleeping.cell(self.idle_anim_frame / 4);
                }
                // One nap in four is heard, and so is one awakening in four.
                if self.idle_anim_frame == 8 && self.rng.next().is_multiple_of(4) {
                    self.sound = Some(Sound::Sleep);
                }
                if self.idle_anim_frame > 192 && !self.force_sleep && !self.away {
                    if self.rng.next().is_multiple_of(4) {
                        self.sound = Some(Sound::Wake);
                    }
                    self.reset_idle_animation();
                }
            }
            Some(
                anim @ (Anim::ScratchWallN
                | Anim::ScratchWallS
                | Anim::ScratchWallE
                | Anim::ScratchWallW
                | Anim::ScratchSelf),
            ) => {
                self.cell = anim.cell(self.idle_anim_frame);
                if self.idle_anim_frame > 9 {
                    self.reset_idle_animation();
                }
            }
            _ => {
                self.cell = if self.mouth > 0 {
                    Anim::Tired.cells()[0]
                } else {
                    Anim::Idle.cells()[0]
                };
                return;
            }
        }

        self.idle_anim_frame += 1;
    }

    /// Double-click / hotkey: sleeps where it is (or wakes up).
    pub fn toggle_sleep(&mut self) {
        self.nudge = false;
        self.reset_idle_animation();
        self.force_sleep = !self.force_sleep;
        if self.force_sleep {
            // Sleeps exactly where it is: the target becomes the cat itself.
            if self.pos != self.mouse {
                self.leave_perch();
            }
            self.seek_perch = false;
            self.mouse = self.pos;
        }
    }

    pub fn begin_grab(&mut self) {
        self.grabbing = true;
        self.falling = None;
        self.prey = None;
        self.leave_perch();
        self.meow();
        self.grab_stop = true;
    }

    pub fn end_grab(&mut self) {
        self.grabbing = false;
        self.grab_stop = true;
        self.nudge = true;
        self.reset_idle_animation();
        if self.force_sleep || self.roam {
            // A sleeping or roaming cat stays where it was dropped, instead of
            // running back to its previous target.
            self.mouse = self.pos;
        }
    }

    /// Sprite while dragging: scratches the wall opposite to the movement direction.
    pub fn grab_sprite(&mut self, dx: f64, dy: f64) {
        let (adx, ady) = (dx.abs(), dy.abs());
        if adx > ady && adx > 10.0 {
            self.grab_stop = false;
            self.cell = (if dx > 0.0 {
                Anim::ScratchWallW
            } else {
                Anim::ScratchWallE
            })
            .cells()[0];
        } else if ady > adx && ady > 10.0 {
            self.grab_stop = false;
            self.cell = (if dy > 0.0 {
                Anim::ScratchWallN
            } else {
                Anim::ScratchWallS
            })
            .cells()[0];
        }
    }
}

/// Maps the normalized cat->cursor vector to a direction animation.
/// Same +-0.5 thresholds as the original: `ny > 0.5` = north, etc.
pub fn direction(nx: f64, ny: f64) -> Anim {
    // -1 = north/west, 1 = south/east (y grows downward on screen)
    let v = if ny > 0.5 {
        -1
    } else if ny < -0.5 {
        1
    } else {
        0
    };
    let h = if nx > 0.5 {
        -1
    } else if nx < -0.5 {
        1
    } else {
        0
    };

    match (v, h) {
        (-1, -1) => Anim::NW,
        (-1, 0) => Anim::N,
        (-1, 1) => Anim::NE,
        (0, -1) => Anim::W,
        (0, 1) => Anim::E,
        (1, -1) => Anim::SW,
        (1, 0) => Anim::S,
        (1, 1) => Anim::SE,
        // Unreachable for a unit vector (at least one axis exceeds 0.5),
        // but a fallback is kept so an invalid cell is never drawn.
        _ => Anim::E,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::SQRT_2;

    fn bounds() -> Bounds {
        Bounds {
            min_x: 16.0,
            min_y: 16.0,
            max_x: 1900.0,
            max_y: 1000.0,
        }
    }

    #[test]
    fn directions_follow_the_original_thresholds() {
        assert_eq!(direction(-1.0, 0.0), Anim::E);
        assert_eq!(direction(1.0, 0.0), Anim::W);
        assert_eq!(direction(0.0, 1.0), Anim::N);
        assert_eq!(direction(0.0, -1.0), Anim::S);
        assert_eq!(direction(-SQRT_2 / 2.0, SQRT_2 / 2.0), Anim::NE);
        assert_eq!(direction(SQRT_2 / 2.0, -SQRT_2 / 2.0), Anim::SW);
    }

    #[test]
    fn direction_is_always_defined_for_a_unit_vector() {
        for i in 0..360 {
            let a = (i as f64).to_radians();
            let (nx, ny) = (a.cos(), a.sin());
            assert!((nx * nx + ny * ny - 1.0).abs() < 1e-9);
            // Only needs to return one of the 8 directions (never panic).
            let _ = direction(nx, ny);
        }
    }

    #[test]
    fn moves_at_most_ten_pixels_per_tick() {
        let mut neko = Cat::new(Point::new(500.0, 500.0), Point::new(0.0, 0.0), 10.0, 7);
        let before = neko.pos;
        neko.tick(bounds());
        let moved = ((neko.pos.x - before.x).powi(2) + (neko.pos.y - before.y).powi(2)).sqrt();
        assert!((moved - 10.0).abs() < 1e-6, "moved {moved}");
    }

    #[test]
    fn distance_to_cursor_shrinks_every_tick() {
        let mut neko = Cat::new(Point::new(500.0, 500.0), Point::new(0.0, 500.0), 10.0, 7);
        let mut last = 500.0;
        for _ in 0..10 {
            neko.tick(bounds());
            let d = (neko.pos.x - neko.mouse.x).abs();
            assert!(d <= last, "distance increased");
            last = d;
        }
        assert!(
            (last - 400.0).abs() < 1e-6,
            "10 ticks * 10px = 100px, {last} left"
        );
    }

    #[test]
    fn stops_at_the_stop_distance() {
        let mut neko = Cat::new(Point::new(48.0, 500.0), Point::new(11.0, 500.0), 10.0, 7);
        for _ in 0..50 {
            neko.tick(bounds());
        }
        let d = (neko.pos.x - neko.mouse.x).abs();
        assert!(d <= IDLE_STOP_DISTANCE, "did not stop, distance {d}");
        assert_eq!(neko.cell, Anim::Idle.cells()[0]);
    }

    #[test]
    fn never_leaves_the_usable_area() {
        let mut neko = Cat::new(
            Point::new(100.0, 100.0),
            Point::new(-5000.0, -5000.0),
            10.0,
            7,
        );
        for _ in 0..500 {
            neko.tick(bounds());
            assert!(neko.pos.x >= bounds().min_x - 1e-9 && neko.pos.y >= bounds().min_y - 1e-9);
        }
        assert_eq!(neko.pos.x, bounds().min_x);
        assert_eq!(neko.pos.y, bounds().min_y);
    }

    #[test]
    fn sleeping_freezes_the_target_on_the_cat_itself() {
        let mut neko = Cat::new(Point::new(500.0, 500.0), Point::new(0.0, 0.0), 10.0, 7);
        neko.toggle_sleep();
        assert!(neko.force_sleep);
        assert_eq!(neko.mouse, neko.pos);

        // First tick: "tired" pose.
        neko.tick(bounds());
        assert_eq!(neko.cell, Anim::Tired.cells()[0]);

        // After ~8 ticks it actually lies down.
        for _ in 0..10 {
            neko.tick(bounds());
        }
        assert_eq!(neko.pos, Point::new(500.0, 500.0));
        assert!(Anim::Sleeping.cells().contains(&neko.cell));
    }

    #[test]
    fn sleeping_cat_stays_asleep_where_it_is_dropped() {
        let mut neko = Cat::new(Point::new(500.0, 500.0), Point::new(0.0, 0.0), 10.0, 7);
        neko.toggle_sleep();
        for _ in 0..20 {
            neko.tick(bounds());
        }
        assert!(Anim::Sleeping.cells().contains(&neko.cell));

        neko.begin_grab();
        neko.pos = Point::new(800.0, 400.0);
        neko.tick(bounds());
        neko.end_grab();

        for _ in 0..20 {
            neko.tick(bounds());
            assert_eq!(neko.pos, Point::new(800.0, 400.0), "ran back to old spot");
        }
        assert!(Anim::Sleeping.cells().contains(&neko.cell));
    }

    #[test]
    fn dragging_turns_off_the_chase() {
        let mut neko = Cat::new(Point::new(500.0, 500.0), Point::new(0.0, 0.0), 10.0, 7);
        neko.begin_grab();
        neko.tick(bounds());
        assert_eq!(neko.pos, Point::new(500.0, 500.0));
        assert_eq!(neko.cell, Anim::Alert.cells()[0]);
    }
}
