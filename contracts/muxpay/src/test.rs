#![cfg(test)]
extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, MuxedAddress as _},
    token, Address, BytesN, Env, MuxedAddress, String,
};

struct Setup<'a> {
    env: Env,
    vault: MuxVaultClient<'a>,
    vault_id: Address,
    token: Address,
    admin: Address,
    operator: Address,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let operator = Address::generate(&env);
    let vault_id = env.register(MuxVault, (admin.clone(), operator.clone()));
    let vault = MuxVaultClient::new(&env, &vault_id);
    let issuer = Address::generate(&env);
    let token = env.register_stellar_asset_contract_v2(issuer).address();
    Setup {
        env,
        vault,
        vault_id,
        token,
        admin,
        operator,
    }
}

fn mint(s: &Setup, to: &Address, amount: i128) {
    token::StellarAssetClient::new(&s.env, &s.token).mint(to, &amount);
}

fn tok_balance(s: &Setup, a: &Address) -> i128 {
    token::TokenClient::new(&s.env, &s.token).balance(a)
}

fn w(s: &Setup, id: u64) -> MuxedAddress {
    MuxedAddress::new(s.vault_id.clone(), id)
}

fn stdstr(s: &String) -> std::string::String {
    let mut buf = std::vec![0u8; s.len() as usize];
    s.copy_into_slice(&mut buf);
    std::string::String::from_utf8(buf).unwrap()
}

#[test]
fn registers_customers_with_w_addresses() {
    let s = setup();
    let alice = Address::generate(&s.env);
    let bob = Address::generate(&s.env);
    let id1 = s
        .vault
        .register_customer(&alice, &String::from_str(&s.env, "alice"));
    let id2 = s
        .vault
        .register_customer(&bob, &String::from_str(&s.env, "bob"));
    assert_eq!((id1, id2), (1, 2));
    assert_eq!(s.vault.customer_count(), 2);

    let a1 = s.vault.deposit_address(&id1);
    let expected = w(&s, id1).to_strkey();
    assert_eq!(stdstr(&a1), stdstr(&expected));
    assert!(stdstr(&a1).starts_with('W'));
    assert_ne!(stdstr(&a1), stdstr(&s.vault.deposit_address(&id2)));
    let c = s.vault.customer(&id1);
    assert_eq!(c.owner, alice);
    assert_eq!(c.deposit_address, a1);
}

#[test]
fn trustless_deposit_attributes_by_mux_id() {
    let s = setup();
    let alice = Address::generate(&s.env);
    let bob = Address::generate(&s.env);
    let payer = Address::generate(&s.env);
    let a = s
        .vault
        .register_customer(&alice, &String::from_str(&s.env, "alice"));
    let b = s
        .vault
        .register_customer(&bob, &String::from_str(&s.env, "bob"));
    mint(&s, &payer, 1_000);

    let bal = s.vault.deposit(&payer, &s.token, &300, w(&s, a));
    assert_eq!(bal, 300);
    s.vault.deposit(&payer, &s.token, &50, w(&s, b));
    s.vault.deposit(&payer, &s.token, &25, w(&s, a));

    assert_eq!(s.vault.balance(&a, &s.token), 325);
    assert_eq!(s.vault.balance(&b, &s.token), 50);
    assert_eq!(tok_balance(&s, &payer), 625);
    let r = s.vault.reconcile(&s.token);
    assert_eq!(
        (r.held, r.liabilities, r.unattributed, r.solvent),
        (375, 375, 0, true)
    );
}

#[test]
fn deposit_rejects_bad_targets_and_amounts() {
    let s = setup();
    let alice = Address::generate(&s.env);
    let payer = Address::generate(&s.env);
    let a = s
        .vault
        .register_customer(&alice, &String::from_str(&s.env, "alice"));
    mint(&s, &payer, 1_000);

    // plain C address of the vault: no mux id
    let plain = MuxedAddress::from(s.vault_id.clone());
    assert_eq!(
        s.vault.try_deposit(&payer, &s.token, &10, &plain),
        Err(Ok(Error::MissingMuxId))
    );
    // W address of some other contract
    let other = MuxedAddress::new(Address::generate(&s.env), a);
    assert_eq!(
        s.vault.try_deposit(&payer, &s.token, &10, &other),
        Err(Ok(Error::WrongVault))
    );
    // muxed account (M...) address
    let m = MuxedAddress::generate(&s.env);
    assert_eq!(
        s.vault.try_deposit(&payer, &s.token, &10, &m),
        Err(Ok(Error::WrongVault))
    );
    // unregistered mux id
    assert_eq!(
        s.vault.try_deposit(&payer, &s.token, &10, w(&s, 99)),
        Err(Ok(Error::UnknownCustomer))
    );
    // non-positive amount
    assert_eq!(
        s.vault.try_deposit(&payer, &s.token, &0, w(&s, a)),
        Err(Ok(Error::InvalidAmount))
    );
    assert_eq!(tok_balance(&s, &payer), 1_000);
}

#[test]
fn external_credit_is_bounded_and_idempotent() {
    let s = setup();
    let bob = Address::generate(&s.env);
    let exchange = Address::generate(&s.env);
    let b = s
        .vault
        .register_customer(&bob, &String::from_str(&s.env, "bob"));
    mint(&s, &exchange, 1_000);

    // Exchange sends straight to bob's W address through the SAC.
    token::TokenClient::new(&s.env, &s.token).transfer(&exchange, w(&s, b), &200);
    assert_eq!(tok_balance(&s, &s.vault_id), 200);
    let r = s.vault.reconcile(&s.token);
    assert_eq!((r.held, r.liabilities, r.unattributed), (200, 0, 200));

    let reference = BytesN::from_array(&s.env, &[7u8; 32]);
    // cannot credit more than arrived
    assert_eq!(
        s.vault.try_credit_external(&s.token, &b, &201, &reference),
        Err(Ok(Error::InsufficientUnattributed))
    );
    assert_eq!(s.vault.credit_external(&s.token, &b, &200, &reference), 200);
    assert!(s.vault.is_credited(&reference));
    // same reference cannot be credited twice
    assert_eq!(
        s.vault.try_credit_external(&s.token, &b, &1, &reference),
        Err(Ok(Error::DuplicateRef))
    );
    let r = s.vault.reconcile(&s.token);
    assert_eq!((r.held, r.liabilities, r.unattributed), (200, 200, 0));
}

#[test]
fn donations_show_up_as_unattributed() {
    let s = setup();
    let donor = Address::generate(&s.env);
    mint(&s, &donor, 10);
    token::TokenClient::new(&s.env, &s.token).transfer(
        &donor,
        MuxedAddress::from(s.vault_id.clone()),
        &10,
    );
    let r = s.vault.reconcile(&s.token);
    assert_eq!(
        (r.held, r.liabilities, r.unattributed, r.solvent),
        (10, 0, 10, true)
    );
}

#[test]
fn withdraw_pays_out_and_updates_ledger() {
    let s = setup();
    let alice = Address::generate(&s.env);
    let payer = Address::generate(&s.env);
    let dest = Address::generate(&s.env);
    let a = s
        .vault
        .register_customer(&alice, &String::from_str(&s.env, "alice"));
    mint(&s, &payer, 1_000);
    s.vault.deposit(&payer, &s.token, &400, w(&s, a));

    assert_eq!(
        s.vault
            .try_withdraw(&a, &s.token, &401, MuxedAddress::from(dest.clone())),
        Err(Ok(Error::InsufficientBalance))
    );
    let left = s
        .vault
        .withdraw(&a, &s.token, &150, MuxedAddress::from(dest.clone()));
    assert_eq!(left, 250);
    assert_eq!(tok_balance(&s, &dest), 150);
    assert_eq!(s.vault.balance(&a, &s.token), 250);
    let r = s.vault.reconcile(&s.token);
    assert_eq!((r.held, r.liabilities, r.solvent), (250, 250, true));
}

#[test]
fn withdraw_requires_customer_owner_auth() {
    let s = setup();
    let alice = Address::generate(&s.env);
    let payer = Address::generate(&s.env);
    let a = s
        .vault
        .register_customer(&alice, &String::from_str(&s.env, "alice"));
    mint(&s, &payer, 100);
    s.vault.deposit(&payer, &s.token, &100, w(&s, a));

    s.env.set_auths(&[]);
    assert!(s
        .vault
        .try_withdraw(&a, &s.token, &10, MuxedAddress::from(payer.clone()))
        .is_err());
    assert_eq!(s.vault.balance(&a, &s.token), 100);
}

#[test]
fn only_operator_can_credit_external() {
    let s = setup();
    let bob = Address::generate(&s.env);
    let b = s
        .vault
        .register_customer(&bob, &String::from_str(&s.env, "bob"));
    s.env.set_auths(&[]);
    let reference = BytesN::from_array(&s.env, &[1u8; 32]);
    assert!(s
        .vault
        .try_credit_external(&s.token, &b, &1, &reference)
        .is_err());
    let _ = (&s.admin, &s.operator);
}

#[test]
fn multi_token_ledgers_are_independent() {
    let s = setup();
    let alice = Address::generate(&s.env);
    let payer = Address::generate(&s.env);
    let a = s
        .vault
        .register_customer(&alice, &String::from_str(&s.env, "alice"));
    let token2 = s
        .env
        .register_stellar_asset_contract_v2(Address::generate(&s.env))
        .address();
    mint(&s, &payer, 100);
    token::StellarAssetClient::new(&s.env, &token2).mint(&payer, &70);

    s.vault.deposit(&payer, &s.token, &40, w(&s, a));
    s.vault.deposit(&payer, &token2, &70, w(&s, a));
    assert_eq!(s.vault.balance(&a, &s.token), 40);
    assert_eq!(s.vault.balance(&a, &token2), 70);
    assert_eq!(s.vault.liabilities(&token2), 70);
}
