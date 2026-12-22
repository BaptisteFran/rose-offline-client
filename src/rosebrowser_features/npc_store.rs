use rose_game_common::messages::{client::ClientMessage, server::ServerMessage};
use rose_network_common::Packet;
use rose_network_irose::{
    game_client_packets::{
        PacketClientBankMoveItem, PacketClientBankMoveZuly, PacketClientNpcStoreBuyPricesRequest,
        PacketClientNpcStoreSellPricesRequest, PacketClientSortBank,
    },
    game_server_packets::{
        PacketServerBankMoveZuly, PacketServerNpcStoreBuyPricesReply,
        PacketServerNpcStoreSellPricesReply, ServerPackets,
    },
};

// The base game codec already handles bank items/snapshots and NPC transactions.
pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    Some(match message {
        ClientMessage::NpcStoreBuyPricesRequest {
            npc_entity_id,
            items,
        } => (&PacketClientNpcStoreBuyPricesRequest {
            npc_entity_id: *npc_entity_id,
            items: items.clone(),
        })
            .into(),
        ClientMessage::NpcStoreSellPricesRequest { item_slots } => {
            (&PacketClientNpcStoreSellPricesRequest {
                item_slots: item_slots.clone(),
            })
                .into()
        }
        ClientMessage::BankMoveSlot { src_slot, dst_slot } => {
            (&PacketClientBankMoveItem::MoveSlot {
                src_slot: *src_slot,
                dst_slot: *dst_slot,
            })
                .into()
        }
        ClientMessage::BankDepositMoney { money } => {
            (&PacketClientBankMoveZuly::Deposit { money: *money }).into()
        }
        ClientMessage::BankWithdrawMoney { money } => {
            (&PacketClientBankMoveZuly::Withdraw { money: *money }).into()
        }
        ClientMessage::SortBank => (&PacketClientSortBank).into(),
        _ => return None,
    })
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    Ok(Some(match packet.command {
        command if command == ServerPackets::NpcStoreBuyPricesReply as u16 => {
            ServerMessage::NpcStoreBuyPricesReply {
                prices: PacketServerNpcStoreBuyPricesReply::try_from(packet)?.prices,
            }
        }
        command if command == ServerPackets::NpcStoreSellPricesReply as u16 => {
            ServerMessage::NpcStoreSellPricesReply {
                prices: PacketServerNpcStoreSellPricesReply::try_from(packet)?.prices,
            }
        }
        command if command == ServerPackets::BankMoveZuly as u16 => {
            let PacketServerBankMoveZuly {
                inventory_money,
                bank_money,
            } = PacketServerBankMoveZuly::try_from(packet)?;
            ServerMessage::BankTransactionMoney {
                inventory_money,
                bank_money,
            }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::NpcStoreBuyPricesReply { .. }
            | ServerMessage::NpcStoreSellPricesReply { .. }
            | ServerMessage::BankTransactionMoney { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_game_common::{
        components::{InventoryPageType, ItemSlot, Money},
        messages::{client::NpcStoreBuyPriceQuery, ClientEntityId},
    };
    use rose_network_common::PacketWriter;

    #[test]
    fn quotes_round_trip_without_changing_slots_or_prices() {
        let npc_entity_id = ClientEntityId(42);
        let item_slot = ItemSlot::Inventory(InventoryPageType::Materials, 29);
        let request = encode_client(&ClientMessage::NpcStoreBuyPricesRequest {
            npc_entity_id,
            items: vec![NpcStoreBuyPriceQuery {
                tab_index: 3,
                item_index: 41,
            }],
        })
        .unwrap();
        let request = PacketClientNpcStoreBuyPricesRequest::try_from(&request).unwrap();
        assert_eq!(request.npc_entity_id, npc_entity_id);
        assert_eq!(request.items.len(), 1);
        assert_eq!(
            (request.items[0].tab_index, request.items[0].item_index),
            (3, 41)
        );

        let request = encode_client(&ClientMessage::NpcStoreSellPricesRequest {
            item_slots: vec![item_slot],
        })
        .unwrap();
        assert_eq!(
            PacketClientNpcStoreSellPricesRequest::try_from(&request)
                .unwrap()
                .item_slots,
            [item_slot]
        );

        let prices = vec![(3, 41, 0), (0, 12, 4320)];
        let reply = Packet::from(&PacketServerNpcStoreBuyPricesReply {
            prices: prices.clone(),
        });
        let reply = decode_server(&reply).unwrap().unwrap();
        assert!(is_message(&reply));
        assert!(
            matches!(reply, ServerMessage::NpcStoreBuyPricesReply { prices: p } if p == prices)
        );

        let prices = vec![(item_slot, 9_000_000_001)];
        let reply = Packet::from(&PacketServerNpcStoreSellPricesReply {
            prices: prices.clone(),
        });
        let reply = decode_server(&reply).unwrap().unwrap();
        assert!(is_message(&reply));
        assert!(
            matches!(reply, ServerMessage::NpcStoreSellPricesReply { prices: p } if p == prices)
        );
    }

    #[test]
    fn bank_extensions_use_the_existing_server_layouts() {
        let money = Money(9_007_199_254_740_999);
        let deposit = encode_client(&ClientMessage::BankDepositMoney { money }).unwrap();
        let withdraw = encode_client(&ClientMessage::BankWithdrawMoney { money }).unwrap();
        assert!(matches!(
            PacketClientBankMoveZuly::try_from(&deposit).unwrap(),
            PacketClientBankMoveZuly::Deposit { money: m } if m == money
        ));
        assert!(matches!(
            PacketClientBankMoveZuly::try_from(&withdraw).unwrap(),
            PacketClientBankMoveZuly::Withdraw { money: m } if m == money
        ));
        let move_slot = encode_client(&ClientMessage::BankMoveSlot {
            src_slot: 0,
            dst_slot: 199,
        })
        .unwrap();
        assert!(matches!(
            PacketClientBankMoveItem::try_from(&move_slot).unwrap(),
            PacketClientBankMoveItem::MoveSlot {
                src_slot: 0,
                dst_slot: 199
            }
        ));
        let sort = encode_client(&ClientMessage::SortBank).unwrap();
        assert!(sort.data.is_empty());
        PacketClientSortBank::try_from(&sort).unwrap();

        let reply = Packet::from(&PacketServerBankMoveZuly {
            inventory_money: Money(1),
            bank_money: money,
        });
        let reply = decode_server(&reply).unwrap().unwrap();
        assert!(is_message(&reply));
        assert!(matches!(
            reply,
            ServerMessage::BankTransactionMoney { inventory_money: Money(1), bank_money } if bank_money == money
        ));
    }

    #[test]
    fn unrelated_packets_fall_through_and_truncated_quotes_fail() {
        let bank_open = PacketWriter::new(ServerPackets::BankOpen as u16).into();
        assert!(decode_server(&bank_open).unwrap().is_none());
        assert!(encode_client(&ClientMessage::BankOpen).is_none());
        let mut writer = PacketWriter::new(ServerPackets::NpcStoreBuyPricesReply as u16);
        writer.write_u8(1);
        assert!(decode_server(&writer.into()).is_err());
    }
}
