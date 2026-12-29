//! Wire delays between placed nodes.

use crate::aig::Var;

/// A location on the device grid.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Position {
    pub x: f32,
    pub y: f32,
}

#[derive(thiserror::Error, Clone, PartialEq, Debug)]
pub enum DistanceTableError {
    #[error("the distance table is empty; give at least the delay at distance (0, 0)")]
    Empty,
    #[error("column {dx} of the distance table has {found} delays; column 0 has {expected}")]
    Ragged {
        dx: usize,
        found: usize,
        expected: usize,
    },
    #[error("the delay at distance ({dx}, {dy}) is {delay}; give a finite delay of at least 0")]
    Delay { dx: usize, dy: usize, delay: f32 },
}

/// Wire delay by horizontal and vertical distance, linear between whole distances.
#[derive(Clone, PartialEq, Debug)]
pub struct DistanceTable {
    columns: Vec<Vec<f32>>,
}

impl DistanceTable {
    /// `columns[dx][dy]` is the delay of a wire that spans `dx` by `dy`.
    pub fn new(columns: Vec<Vec<f32>>) -> Result<DistanceTable, DistanceTableError> {
        let expected = columns.first().map_or(0, Vec::len);
        if expected == 0 {
            return Err(DistanceTableError::Empty);
        }
        for (dx, column) in columns.iter().enumerate() {
            if column.len() != expected {
                return Err(DistanceTableError::Ragged {
                    dx,
                    found: column.len(),
                    expected,
                });
            }
            if let Some(dy) = column.iter().position(|d| !d.is_finite() || *d < 0.0) {
                let delay = column[dy];
                return Err(DistanceTableError::Delay { dx, dy, delay });
            }
        }
        Ok(DistanceTable { columns })
    }

    /// The longest horizontal and vertical distance with a delay.
    pub fn reach(&self) -> (usize, usize) {
        (self.columns.len() - 1, self.columns[0].len() - 1)
    }

    fn between(&self, a: Position, b: Position) -> f32 {
        let (reach_x, reach_y) = self.reach();
        let (dx, dy) = ((a.x - b.x).abs(), (a.y - b.y).abs());
        let (x0, y0) = ((dx as usize).min(reach_x), (dy as usize).min(reach_y));
        let (x1, y1) = ((x0 + 1).min(reach_x), (y0 + 1).min(reach_y));
        let (tx, ty) = (dx - x0 as f32, dy - y0 as f32);
        let along_y = |x: usize| {
            let column = &self.columns[x];
            column[y0] + ty * (column[y1] - column[y0])
        };
        along_y(x0) + tx * (along_y(x1) - along_y(x0))
    }
}

/// The position of every var and CO of one AIG, with the delay of a wire between two of them.
/// The members of a choice class need the position of its head.
#[derive(Clone, Debug)]
pub struct NodeWires<'a> {
    /// `None` for the constant and for vars that no wire reaches.
    pub vars: Vec<Option<Position>>,
    pub cos: Vec<Position>,
    pub delay: &'a DistanceTable,
}

impl NodeWires<'_> {
    fn at(&self, var: Var) -> Position {
        self.vars[var.index()].expect("every var on a wire has a position")
    }

    pub(super) fn between(&self, from: Var, to: Var) -> f32 {
        self.delay.between(self.at(from), self.at(to))
    }

    /// Delay from `driver` to CO `co`; a constant needs no wire.
    pub(super) fn to_co(&self, driver: Var, co: usize) -> f32 {
        if driver == Var::CONST {
            return 0.0;
        }
        self.delay.between(self.at(driver), self.cos[co])
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case(0.0, 0.0, 1.0)]
    #[case(-1.0, 0.0, 3.0)]
    #[case(0.0, 0.5, 1.5)]
    #[case(0.5, 1.0, 4.0)]
    #[case(1.0, -1.0, 6.0)]
    fn delay_is_linear_between_whole_distances(
        #[case] x: f32,
        #[case] y: f32,
        #[case] expected: f32,
    ) {
        let table = DistanceTable::new(vec![vec![1.0, 2.0], vec![3.0, 6.0]]).unwrap();
        let origin = Position { x: 0.0, y: 0.0 };
        assert_eq!(table.between(origin, Position { x, y }), expected);
    }

    #[rstest]
    #[case(vec![], "is empty")]
    #[case(vec![vec![1.0, 2.0], vec![1.0]], "column 1")]
    #[case(vec![vec![1.0, -2.0]], "distance (0, 1) is -2")]
    fn new_rejects_a_table_without_every_delay(
        #[case] columns: Vec<Vec<f32>>,
        #[case] message: &str,
    ) {
        let error = DistanceTable::new(columns).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
}
