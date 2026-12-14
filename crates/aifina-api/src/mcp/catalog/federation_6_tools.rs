//! Canonical Sibling facade declarations from S03.04.
use super::{ToolDefinition, ToolId::Federation, arguments::*, declaration};

pub(super) const SETTLEMENT_SCHEMA: &str =
    include_str!("../../../../../contracts/schemas/f01-deal-settlement.v1.schema.json");

#[rustfmt::skip]
pub(super) const TOOLS: [ToolDefinition<'static>; 6] = [
    // federation
    declaration(Federation(1), "aifina.federation.get_deal_settlement_status", 0, "treasury.calendar.read", DEAL,
        "Чтение статуса оплаты счёта, авансов У.Е. `ADVANCE_LOCK` и дебиторки по `dealUuid`"),
    declaration(Federation(2), "aifina.federation.list_counterparty_acts_and_upd", 0, "doc.primary.read", PARTY_ID,
        "Список выставленных счетов и статусов подписания УПД `5.03` в ЭДО (без чувствительных проводок)"),
    declaration(Federation(3), "aifina.federation.check_counterparty_compliance_54_1", 0, "org.party.read", PARTY_ID,
        "Выдача светофора ст. 54.1 НК РФ (`GREEN / YELLOW / RED`) и блокировок ст. 76 НК для карточки клиента CRM"),
    declaration(Federation(4), "aifina.federation.reserve_deal_stock_soft", 1, "inventory.movement.post", DEAL,
        "Мягкое резервирование свободного остатка склада под выигранную сделку (`0` проводок в `fin_journal_entry`)"),
    declaration(Federation(5), "aifina.federation.release_deal_stock_soft", 1, "inventory.movement.post", DEAL,
        "Компенсирующее снятие мягкого резерва при откате межсистемной саги `ScenarioRunner`"),
    declaration(Federation(6), "aifina.federation.propose_deal_closing_request", 1, "doc.primary.draft", DEAL,
        "Создаёт исключительно безопасный черновик счёта / УПД в очереди Главбуха (`doc_draft_entry`); прямая проводка в ГК из CRM-бота невозможна"),
];
