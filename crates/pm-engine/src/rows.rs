//! Where thumbnails sit: in rows that fill the width, each photo in its own shape.

use std::ops::Range;

/// A photo that is wider or taller than this is shown smaller in its place, so
/// that no panorama takes up a whole screen of rows.
const SHAPES: (f32, f32) = (0.45, 3.2);

/// What rows look like. In physical pixels, like all positions here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spacing {
    /// How high photos should be. Rows differ a little from it, to fill the width.
    pub height: f32,
    pub gap: f32,
    /// Room under each photo for stars and flags, or for a name.
    pub caption: f32,
}

impl Spacing {
    pub fn scaled(self, by: f32) -> Self {
        let Self { height, gap, caption } = self;
        Self { height: height * by, gap: (gap * by).round(), caption: (caption * by).round() }
    }
}

#[derive(Clone, Copy, Debug)]
struct Row {
    first: usize,
    top: f32,
    height: f32,
}

#[derive(Clone, Debug)]
pub struct PhotoRows {
    rows: Vec<Row>,
    /// The left edge of each photo, and its width.
    spans: Vec<(f32, f32)>,
    spacing: Spacing,
}

impl PhotoRows {
    /// `shapes` has the width of each photo over its height.
    pub fn new(shapes: impl IntoIterator<Item = f32>, width: f32, spacing: Spacing) -> Self {
        let Spacing { height: wanted, gap, .. } = spacing;
        let shapes = shapes.into_iter().map(|s| match s.is_finite() {
            true => s.clamp(SHAPES.0, SHAPES.1),
            false => 1.5,
        });
        let mut made = Self { rows: Vec::new(), spans: Vec::new(), spacing };
        let mut row: Vec<f32> = Vec::new();
        let mut sum = 0.0;
        // The height at which so many photos fill the width.
        let filling = |sum: f32, count: usize| (width - gap * (count + 1) as f32) / sum;
        for shape in shapes {
            let before = filling(sum, row.len());
            let after = filling(sum + shape, row.len() + 1);
            // Whichever comes closer to the height that is wanted.
            if after < wanted && !row.is_empty() && before * after < wanted * wanted {
                made.add(&row, before, width);
                (row, sum) = (vec![shape], shape);
            } else {
                row.push(shape);
                sum += shape;
                if after <= wanted {
                    made.add(&row, after, width);
                    row.clear();
                    sum = 0.0;
                }
            }
        }
        if !row.is_empty() {
            // The last row is as high as the others and ends where it ends, unless
            // it nearly fills the width anyway.
            let usual = made.rows.last().map_or(wanted, |r| r.height);
            let full = filling(sum, row.len());
            made.add(&row, if full < usual * 1.12 { full } else { usual }, width);
        }
        made
    }

    fn add(&mut self, shapes: &[f32], height: f32, width: f32) {
        let (gap, height) = (self.spacing.gap, height.max(1.0).round());
        let top = self.rows.last().map_or(gap, |r| r.top + self.row_height(r));
        self.rows.push(Row { first: self.spans.len(), top, height });
        // Photos begin and end on whole pixels, and what that adds up to is shared.
        let exact: f32 = shapes.iter().sum::<f32>() * height + gap * (shapes.len() + 1) as f32;
        let stretch = if (exact - width).abs() < height * 0.1 {
            (width - exact) / shapes.len() as f32
        } else {
            0.0
        };
        let mut x = gap;
        for shape in shapes {
            let wide = shape * height + stretch;
            let (left, right) = (x.round(), (x + wide).round());
            self.spans.push((left, (right - left).max(1.0)));
            x += wide + gap;
        }
    }

    fn row_height(&self, row: &Row) -> f32 {
        row.height + self.spacing.caption + self.spacing.gap
    }

    pub fn len(&self) -> usize {
        self.spans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// The height of everything, with the gaps around it.
    pub fn height(&self) -> f32 {
        self.rows.last().map_or(0.0, |r| r.top + self.row_height(r))
    }

    fn row_at(&self, y: f32) -> usize {
        self.rows.partition_point(|r| r.top - self.spacing.gap / 2.0 <= y).saturating_sub(1)
    }

    fn row_of(&self, index: usize) -> usize {
        self.rows.partition_point(|r| r.first <= index).saturating_sub(1)
    }

    fn photos_in(&self, row: usize) -> Range<usize> {
        let first = self.rows.get(row).map_or(0, |r| r.first);
        first..self.rows.get(row + 1).map_or(self.spans.len(), |r| r.first)
    }

    /// The photos that can be seen, for a view that begins at `scroll`.
    pub fn visible(&self, scroll: f32, view_height: f32) -> Range<usize> {
        if self.rows.is_empty() || scroll + view_height < 0.0 {
            return 0..0;
        }
        let bottom = |r: &Row| r.top + self.row_height(r);
        let first = self.rows.partition_point(|r| bottom(r) <= scroll);
        let last = self.rows.partition_point(|r| r.top < scroll + view_height);
        if first >= last {
            return 0..0;
        }
        self.photos_in(first).start..self.photos_in(last - 1).end
    }

    /// The top and bottom of a photo's row, including the gaps around it.
    pub fn row_span(&self, index: usize) -> (f32, f32) {
        let Some(row) = self.rows.get(self.row_of(index)) else { return (0.0, 0.0) };
        (row.top - self.spacing.gap, row.top + self.row_height(row))
    }

    /// The photo at a place. The gaps belong to the photos next to them.
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if self.is_empty() || y < 0.0 || y >= self.height() {
            return None;
        }
        let row = self.photos_in(self.row_at(y));
        let end = self.spans[row.end - 1];
        (x < end.0 + end.1 + self.spacing.gap).then(|| self.nearest(row, x))
    }

    fn nearest(&self, row: Range<usize>, x: f32) -> usize {
        let gap = self.spacing.gap / 2.0;
        let after = self.spans[row.clone()].partition_point(|(left, _)| left - gap <= x);
        row.start + after.saturating_sub(1)
    }

    /// The photo nearest to `x`, so many rows below or above the one of `index`.
    pub fn across(&self, index: usize, rows: isize, x: f32) -> Option<usize> {
        let row = self.row_of(index).checked_add_signed(rows)?;
        (row < self.rows.len()).then(|| self.nearest(self.photos_in(row), x))
    }

    /// The photo nearest to a place, wherever it is.
    pub fn near(&self, x: f32, y: f32) -> Option<usize> {
        (!self.is_empty()).then(|| self.nearest(self.photos_in(self.row_at(y)), x))
    }

    /// Left, top, width and height of a photo, before scrolling.
    pub fn rect(&self, index: usize) -> [f32; 4] {
        let Some((left, width)) = self.spans.get(index).copied() else { return [0.0; 4] };
        let row = self.rows[self.row_of(index)];
        [left, row.top, width, row.height]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPACING: Spacing = Spacing { height: 160.0, gap: 12.0, caption: 18.0 };

    fn mixed(count: usize) -> Vec<f32> {
        (0..count).map(|i| [1.5, 1.5, 0.6667, 1.5, 1.0, 0.6667, 1.7778][i % 7]).collect()
    }

    #[test]
    fn rows_fill_the_width_and_keep_every_shape() {
        let shapes = mixed(400);
        for width in [700.0, 1111.0, 2400.0] {
            let rows = PhotoRows::new(shapes.iter().copied(), width, SPACING);
            assert_eq!(rows.len(), 400);
            for row in 0..rows.rows.len() - 1 {
                let photos = rows.photos_in(row);
                assert_eq!(rows.rect(photos.start)[0], 12.0);
                let [x, _, w, h] = rows.rect(photos.end - 1);
                assert!((x + w - (width - 12.0)).abs() <= 1.0, "{width}: row ends at {}", x + w);
                assert!((100.0..260.0).contains(&h), "{width}: a row is {h} high");
            }
            for (index, shape) in shapes.iter().enumerate() {
                let [_, _, w, h] = rows.rect(index);
                assert!((w / h / shape - 1.0).abs() < 0.03, "{w} by {h} for a shape of {shape}");
            }
        }
    }

    #[test]
    fn photos_never_overlap() {
        let rows = PhotoRows::new(mixed(300), 1700.0, SPACING);
        for index in 1..300 {
            let ([x0, y0, w0, h0], [x, y, ..]) = (rows.rect(index - 1), rows.rect(index));
            let beside = y == y0 && x >= x0 + w0 + 11.0;
            let below = x == 12.0 && y == y0 + h0 + 30.0;
            assert!(beside || below, "{index}");
        }
    }

    #[test]
    fn a_few_photos_are_not_blown_up() {
        let rows = PhotoRows::new([1.5, 0.67], 1700.0, SPACING);
        assert_eq!(rows.rect(0), [12.0, 12.0, 240.0, 160.0]);
        // A row that is nearly full does fill the width.
        let rows = PhotoRows::new([1.5; 6], 1600.0, SPACING);
        assert!(rows.rect(5)[0] + rows.rect(5)[2] > 1586.0);
        assert!(PhotoRows::new([], 1700.0, SPACING).height() == 0.0);
    }

    #[test]
    fn a_panorama_stays_within_a_row() {
        let rows = PhotoRows::new([1.5, 1.5, 9.0, 1.5, f32::NAN, 0.01], 1000.0, SPACING);
        assert!((0..6).all(|i| rows.rect(i)[2] <= 976.0 && rows.rect(i)[3] <= 330.0));
    }

    #[test]
    fn only_visible_photos_are_drawn() {
        let rows = PhotoRows::new(mixed(50_000), 1700.0, SPACING);
        let range = rows.visible(100_000.0, 1300.0);
        assert!(range.len() < 80, "{range:?}");
        assert!(rows.rect(range.start)[1] < 100_000.0);
        assert!(rows.rect(range.end)[1] >= 101_300.0);
        assert_eq!(rows.visible(rows.height() - 1300.0, 1300.0).end, 50_000);
        assert_eq!(rows.visible(0.0, 1300.0).start, 0);
        assert!(rows.visible(-2000.0, 1300.0).is_empty());
    }

    #[test]
    fn clicking_a_photo_finds_that_photo() {
        let rows = PhotoRows::new(mixed(1000), 1700.0, SPACING);
        for index in [0, 5, 6, 777, 999] {
            let [x, y, w, h] = rows.rect(index);
            assert_eq!(rows.hit(x + w / 2.0, y + h / 2.0), Some(index));
            assert_eq!(rows.hit(x + 1.0, y + h + 10.0), Some(index), "its stars");
        }
        let [x, y, w, _] = rows.rect(999);
        assert_eq!(rows.hit(x + w + 40.0, y + 5.0), None, "after the last one");
    }

    #[test]
    fn up_and_down_go_to_the_nearest_photo() {
        let rows = PhotoRows::new(mixed(100), 1700.0, SPACING);
        let middle = |i: usize| rows.rect(i)[0] + rows.rect(i)[2] / 2.0;
        let below = rows.across(3, 1, middle(3)).unwrap();
        assert!(rows.rect(below)[1] > rows.rect(3)[1]);
        let near = (0..100).filter(|i| rows.rect(*i)[1] == rows.rect(below)[1]);
        let best = near.min_by(|a, b| {
            (middle(*a) - middle(3)).abs().total_cmp(&(middle(*b) - middle(3)).abs())
        });
        assert!(best.unwrap().abs_diff(below) <= 1);
        assert_eq!(rows.across(3, -1, middle(3)), None);
        assert_eq!(rows.across(99, 1, middle(99)), None);
    }
}
