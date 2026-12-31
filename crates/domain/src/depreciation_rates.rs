//! The depreciation rates of the 減価償却資産の耐用年数等に関する省令, as of
//! its 2026-05-22 revision: 別表第七 (acquired by 2007-03-31), 別表第八 and
//! 別表第九 (acquired from 2007-04-01), and 別表第十 (acquired from 2012-04-01).

use crate::fixed_asset::UsefulLife;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DepreciationRate(u16);

impl DepreciationRate {
    pub(crate) fn thousandths(self) -> i64 {
        self.0.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Guarantee {
    pub(crate) hundred_thousandths: u16,
    pub(crate) revised_rate: DepreciationRate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DecliningBalanceRates {
    pub(crate) rate: DepreciationRate,
    pub(crate) guarantee: Option<Guarantee>,
}

pub(crate) struct Rates {
    useful_life_years: u8,
    pub(crate) old_straight_line: DepreciationRate,
    pub(crate) old_declining_balance: DepreciationRate,
    pub(crate) straight_line: DepreciationRate,
    pub(crate) declining_balance_250: DecliningBalanceRates,
    pub(crate) declining_balance_200: DecliningBalanceRates,
}

const USEFUL_LIFE_COUNT: usize = (UsefulLife::MAX - UsefulLife::MIN + 1) as usize;

struct RatesByUsefulLife([Rates; USEFUL_LIFE_COUNT]);

impl RatesByUsefulLife {
    const fn new(rows: [Rates; USEFUL_LIFE_COUNT]) -> Self {
        let mut index = 0;
        while index < rows.len() {
            assert!(
                rows[index].useful_life_years as usize == UsefulLife::MIN as usize + index,
                "the rows run through every useful life in order"
            );
            index += 1;
        }
        Self(rows)
    }

    fn get(&self, useful_life: UsefulLife) -> &Rates {
        &self.0[usize::from(useful_life.years() - UsefulLife::MIN)]
    }
}

pub(crate) fn rates(useful_life: UsefulLife) -> &'static Rates {
    RATES_BY_USEFUL_LIFE.get(useful_life)
}

const fn unguaranteed(rate: u16) -> DecliningBalanceRates {
    DecliningBalanceRates {
        rate: DepreciationRate(rate),
        guarantee: None,
    }
}

const fn guaranteed(rate: u16, revised_rate: u16, guarantee: u16) -> DecliningBalanceRates {
    DecliningBalanceRates {
        rate: DepreciationRate(rate),
        guarantee: Some(Guarantee {
            hundred_thousandths: guarantee,
            revised_rate: DepreciationRate(revised_rate),
        }),
    }
}

const fn row(
    useful_life_years: u8,
    old_straight_line: u16,
    old_declining_balance: u16,
    straight_line: u16,
    declining_balance_250: DecliningBalanceRates,
    declining_balance_200: DecliningBalanceRates,
) -> Rates {
    Rates {
        useful_life_years,
        old_straight_line: DepreciationRate(old_straight_line),
        old_declining_balance: DepreciationRate(old_declining_balance),
        straight_line: DepreciationRate(straight_line),
        declining_balance_250,
        declining_balance_200,
    }
}

#[rustfmt::skip]
static RATES_BY_USEFUL_LIFE: RatesByUsefulLife = RatesByUsefulLife::new([
    row(2, 500, 684, 500, unguaranteed(1000), unguaranteed(1000)),
    row(3, 333, 536, 334, guaranteed(833, 1000, 2789), guaranteed(667, 1000, 11089)),
    row(4, 250, 438, 250, guaranteed(625, 1000, 5274), guaranteed(500, 1000, 12499)),
    row(5, 200, 369, 200, guaranteed(500, 1000, 6249), guaranteed(400, 500, 10800)),
    row(6, 166, 319, 167, guaranteed(417, 500, 5776), guaranteed(333, 334, 9911)),
    row(7, 142, 280, 143, guaranteed(357, 500, 5496), guaranteed(286, 334, 8680)),
    row(8, 125, 250, 125, guaranteed(313, 334, 5111), guaranteed(250, 334, 7909)),
    row(9, 111, 226, 112, guaranteed(278, 334, 4731), guaranteed(222, 250, 7126)),
    row(10, 100, 206, 100, guaranteed(250, 334, 4448), guaranteed(200, 250, 6552)),
    row(11, 90, 189, 91, guaranteed(227, 250, 4123), guaranteed(182, 200, 5992)),
    row(12, 83, 175, 84, guaranteed(208, 250, 3870), guaranteed(167, 200, 5566)),
    row(13, 76, 162, 77, guaranteed(192, 200, 3633), guaranteed(154, 167, 5180)),
    row(14, 71, 152, 72, guaranteed(179, 200, 3389), guaranteed(143, 167, 4854)),
    row(15, 66, 142, 67, guaranteed(167, 200, 3217), guaranteed(133, 143, 4565)),
    row(16, 62, 134, 63, guaranteed(156, 167, 3063), guaranteed(125, 143, 4294)),
    row(17, 58, 127, 59, guaranteed(147, 167, 2905), guaranteed(118, 125, 4038)),
    row(18, 55, 120, 56, guaranteed(139, 143, 2757), guaranteed(111, 112, 3884)),
    row(19, 52, 114, 53, guaranteed(132, 143, 2616), guaranteed(105, 112, 3693)),
    row(20, 50, 109, 50, guaranteed(125, 143, 2517), guaranteed(100, 112, 3486)),
    row(21, 48, 104, 48, guaranteed(119, 125, 2408), guaranteed(95, 100, 3335)),
    row(22, 46, 99, 46, guaranteed(114, 125, 2296), guaranteed(91, 100, 3182)),
    row(23, 44, 95, 44, guaranteed(109, 112, 2226), guaranteed(87, 91, 3052)),
    row(24, 42, 92, 42, guaranteed(104, 112, 2157), guaranteed(83, 84, 2969)),
    row(25, 40, 88, 40, guaranteed(100, 112, 2058), guaranteed(80, 84, 2841)),
    row(26, 39, 85, 39, guaranteed(96, 100, 1989), guaranteed(77, 84, 2716)),
    row(27, 37, 82, 38, guaranteed(93, 100, 1902), guaranteed(74, 77, 2624)),
    row(28, 36, 79, 36, guaranteed(89, 91, 1866), guaranteed(71, 72, 2568)),
    row(29, 35, 76, 35, guaranteed(86, 91, 1803), guaranteed(69, 72, 2463)),
    row(30, 34, 74, 34, guaranteed(83, 84, 1766), guaranteed(67, 72, 2366)),
    row(31, 33, 72, 33, guaranteed(81, 84, 1688), guaranteed(65, 67, 2286)),
    row(32, 32, 69, 32, guaranteed(78, 84, 1655), guaranteed(63, 67, 2216)),
    row(33, 31, 67, 31, guaranteed(76, 77, 1585), guaranteed(61, 63, 2161)),
    row(34, 30, 66, 30, guaranteed(74, 77, 1532), guaranteed(59, 63, 2097)),
    row(35, 29, 64, 29, guaranteed(71, 72, 1532), guaranteed(57, 59, 2051)),
    row(36, 28, 62, 28, guaranteed(69, 72, 1494), guaranteed(56, 59, 1974)),
    row(37, 27, 60, 28, guaranteed(68, 72, 1425), guaranteed(54, 56, 1950)),
    row(38, 27, 59, 27, guaranteed(66, 67, 1393), guaranteed(53, 56, 1882)),
    row(39, 26, 57, 26, guaranteed(64, 67, 1370), guaranteed(51, 53, 1860)),
    row(40, 25, 56, 25, guaranteed(63, 67, 1317), guaranteed(50, 53, 1791)),
    row(41, 25, 55, 25, guaranteed(61, 63, 1306), guaranteed(49, 50, 1741)),
    row(42, 24, 53, 24, guaranteed(60, 63, 1261), guaranteed(48, 50, 1694)),
    row(43, 24, 52, 24, guaranteed(58, 59, 1248), guaranteed(47, 48, 1664)),
    row(44, 23, 51, 23, guaranteed(57, 59, 1210), guaranteed(45, 46, 1664)),
    row(45, 23, 50, 23, guaranteed(56, 59, 1175), guaranteed(44, 46, 1634)),
    row(46, 22, 49, 22, guaranteed(54, 56, 1175), guaranteed(43, 44, 1601)),
    row(47, 22, 48, 22, guaranteed(53, 56, 1153), guaranteed(43, 44, 1532)),
    row(48, 21, 47, 21, guaranteed(52, 53, 1126), guaranteed(42, 44, 1499)),
    row(49, 21, 46, 21, guaranteed(51, 53, 1102), guaranteed(41, 42, 1475)),
    row(50, 20, 45, 20, guaranteed(50, 53, 1072), guaranteed(40, 42, 1440)),
    row(51, 20, 44, 20, guaranteed(49, 50, 1053), guaranteed(39, 40, 1422)),
    row(52, 20, 43, 20, guaranteed(48, 50, 1036), guaranteed(38, 39, 1422)),
    row(53, 19, 43, 19, guaranteed(47, 48, 1028), guaranteed(38, 39, 1370)),
    row(54, 19, 42, 19, guaranteed(46, 48, 1015), guaranteed(37, 38, 1370)),
    row(55, 19, 41, 19, guaranteed(45, 46, 1007), guaranteed(36, 38, 1337)),
    row(56, 18, 40, 18, guaranteed(45, 46, 961), guaranteed(36, 38, 1288)),
    row(57, 18, 40, 18, guaranteed(44, 46, 952), guaranteed(35, 36, 1281)),
    row(58, 18, 39, 18, guaranteed(43, 44, 945), guaranteed(34, 35, 1281)),
    row(59, 17, 38, 17, guaranteed(42, 44, 934), guaranteed(34, 35, 1240)),
    row(60, 17, 38, 17, guaranteed(42, 44, 895), guaranteed(33, 34, 1240)),
    row(61, 17, 37, 17, guaranteed(41, 42, 892), guaranteed(33, 34, 1201)),
    row(62, 17, 36, 17, guaranteed(40, 42, 882), guaranteed(32, 33, 1201)),
    row(63, 16, 36, 16, guaranteed(40, 42, 847), guaranteed(32, 33, 1165)),
    row(64, 16, 35, 16, guaranteed(39, 40, 847), guaranteed(31, 32, 1165)),
    row(65, 16, 35, 16, guaranteed(38, 39, 847), guaranteed(31, 32, 1130)),
    row(66, 16, 34, 16, guaranteed(38, 39, 828), guaranteed(30, 31, 1130)),
    row(67, 15, 34, 15, guaranteed(37, 38, 828), guaranteed(30, 31, 1097)),
    row(68, 15, 33, 15, guaranteed(37, 38, 810), guaranteed(29, 30, 1097)),
    row(69, 15, 33, 15, guaranteed(36, 38, 800), guaranteed(29, 30, 1065)),
    row(70, 15, 32, 15, guaranteed(36, 38, 771), guaranteed(29, 30, 1034)),
    row(71, 14, 32, 15, guaranteed(35, 36, 771), guaranteed(28, 29, 1034)),
    row(72, 14, 32, 14, guaranteed(35, 36, 751), guaranteed(28, 29, 1006)),
    row(73, 14, 31, 14, guaranteed(34, 35, 751), guaranteed(27, 27, 1063)),
    row(74, 14, 31, 14, guaranteed(34, 35, 738), guaranteed(27, 27, 1035)),
    row(75, 14, 30, 14, guaranteed(33, 34, 738), guaranteed(27, 27, 1007)),
    row(76, 14, 30, 14, guaranteed(33, 34, 726), guaranteed(26, 27, 980)),
    row(77, 13, 30, 13, guaranteed(32, 33, 726), guaranteed(26, 27, 954)),
    row(78, 13, 29, 13, guaranteed(32, 33, 716), guaranteed(26, 27, 929)),
    row(79, 13, 29, 13, guaranteed(32, 33, 693), guaranteed(25, 26, 929)),
    row(80, 13, 28, 13, guaranteed(31, 32, 693), guaranteed(25, 26, 907)),
    row(81, 13, 28, 13, guaranteed(31, 32, 683), guaranteed(25, 26, 884)),
    row(82, 13, 28, 13, guaranteed(30, 31, 683), guaranteed(24, 24, 929)),
    row(83, 12, 27, 13, guaranteed(30, 31, 673), guaranteed(24, 24, 907)),
    row(84, 12, 27, 12, guaranteed(30, 31, 653), guaranteed(24, 24, 885)),
    row(85, 12, 26, 12, guaranteed(29, 30, 653), guaranteed(24, 24, 864)),
    row(86, 12, 26, 12, guaranteed(29, 30, 645), guaranteed(23, 23, 885)),
    row(87, 12, 26, 12, guaranteed(29, 30, 627), guaranteed(23, 23, 864)),
    row(88, 12, 26, 12, guaranteed(28, 29, 627), guaranteed(23, 23, 844)),
    row(89, 12, 26, 12, guaranteed(28, 29, 620), guaranteed(22, 22, 863)),
    row(90, 12, 25, 12, guaranteed(28, 29, 603), guaranteed(22, 22, 844)),
    row(91, 11, 25, 11, guaranteed(27, 27, 649), guaranteed(22, 22, 825)),
    row(92, 11, 25, 11, guaranteed(27, 27, 632), guaranteed(22, 22, 807)),
    row(93, 11, 25, 11, guaranteed(27, 27, 615), guaranteed(22, 22, 790)),
    row(94, 11, 24, 11, guaranteed(27, 27, 598), guaranteed(21, 21, 807)),
    row(95, 11, 24, 11, guaranteed(26, 27, 594), guaranteed(21, 21, 790)),
    row(96, 11, 24, 11, guaranteed(26, 27, 578), guaranteed(21, 21, 773)),
    row(97, 11, 23, 11, guaranteed(26, 27, 563), guaranteed(21, 21, 757)),
    row(98, 11, 23, 11, guaranteed(26, 27, 549), guaranteed(20, 20, 773)),
    row(99, 11, 23, 11, guaranteed(25, 26, 549), guaranteed(20, 20, 757)),
    row(100, 10, 23, 10, guaranteed(25, 26, 546), guaranteed(20, 20, 742)),
]);
