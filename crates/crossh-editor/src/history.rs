// 历史项标识：仅保留 Input 撤销语义所需的版本接口。
pub trait HistoryItem: Clone + PartialEq {
    fn version(&self) -> usize;
    fn set_version(&mut self, version: usize);
}
