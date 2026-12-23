//! Ordered funding and release conditions for escrow milestones (issue #1343).

use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MilestoneError {
    Empty,
    InvalidThreshold,
    NotReached,
    OutOfOrder,
    AlreadyReleased,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Milestone {
    pub threshold_bps: u32,
    pub released: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MilestonePlan {
    milestones: Vec<Milestone>,
}

impl MilestonePlan {
    pub fn new(thresholds: &[u32]) -> Result<Self, MilestoneError> {
        if thresholds.is_empty() {
            return Err(MilestoneError::Empty);
        }
        let mut previous = 0;
        for threshold in thresholds {
            if *threshold <= previous || *threshold > 10_000 {
                return Err(MilestoneError::InvalidThreshold);
            }
            previous = *threshold;
        }
        if previous != 10_000 {
            return Err(MilestoneError::InvalidThreshold);
        }
        Ok(Self {
            milestones: thresholds
                .iter()
                .map(|threshold_bps| Milestone {
                    threshold_bps: *threshold_bps,
                    released: false,
                })
                .collect(),
        })
    }
    pub fn milestones(&self) -> &[Milestone] {
        &self.milestones
    }
    pub fn next_index(&self) -> Option<usize> {
        self.milestones.iter().position(|m| !m.released)
    }
    pub fn reached(&self, index: usize, funded: i128, total: i128) -> Result<bool, MilestoneError> {
        let m = self
            .milestones
            .get(index)
            .ok_or(MilestoneError::OutOfOrder)?;
        if total <= 0 || funded < 0 {
            return Err(MilestoneError::InvalidThreshold);
        }
        let threshold = total
            .checked_mul(m.threshold_bps as i128)
            .ok_or(MilestoneError::InvalidThreshold)?
            / 10_000;
        Ok(funded >= threshold)
    }
    /// Releases the next eligible checkpoint and returns its basis-point band.
    pub fn release_next(
        &mut self,
        funded: i128,
        total: i128,
    ) -> Result<(usize, u32), MilestoneError> {
        let index = self.next_index().ok_or(MilestoneError::AlreadyReleased)?;
        if !self.reached(index, funded, total)? {
            return Err(MilestoneError::NotReached);
        }
        let prior = if index == 0 {
            0
        } else {
            self.milestones[index - 1].threshold_bps
        };
        self.milestones[index].released = true;
        Ok((index, self.milestones[index].threshold_bps - prior))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_empty_plan() {
        assert_eq!(MilestonePlan::new(&[]), Err(MilestoneError::Empty));
    }
    #[test]
    fn requires_ascending_thresholds() {
        assert_eq!(
            MilestonePlan::new(&[5000, 4000, 10000]),
            Err(MilestoneError::InvalidThreshold)
        );
    }
    #[test]
    fn requires_final_full_funding_threshold() {
        assert_eq!(
            MilestonePlan::new(&[5000]),
            Err(MilestoneError::InvalidThreshold)
        );
    }
    #[test]
    fn checks_threshold_against_funding() {
        let p = MilestonePlan::new(&[5000, 10000]).unwrap();
        assert!(!p.reached(0, 49, 100).unwrap());
        assert!(p.reached(0, 50, 100).unwrap());
    }
    #[test]
    fn releases_in_order_and_returns_delta() {
        let mut p = MilestonePlan::new(&[2500, 7000, 10000]).unwrap();
        assert_eq!(p.release_next(70, 100), Ok((0, 2500)));
        assert_eq!(p.release_next(70, 100), Ok((1, 4500)));
    }
    #[test]
    fn blocks_unfunded_and_out_of_order_releases() {
        let mut p = MilestonePlan::new(&[5000, 10000]).unwrap();
        assert_eq!(p.release_next(49, 100), Err(MilestoneError::NotReached));
        assert_eq!(p.reached(9, 100, 100), Err(MilestoneError::OutOfOrder));
    }
    #[test]
    fn rejects_release_after_completion() {
        let mut p = MilestonePlan::new(&[10000]).unwrap();
        p.release_next(100, 100).unwrap();
        assert_eq!(
            p.release_next(100, 100),
            Err(MilestoneError::AlreadyReleased)
        );
    }
}
