#![no_std]
//! MuxPay - MuxVault
//!
//! One Soroban contract that pools customer funds and gives every customer a
//! unique Protocol 30 *muxed contract deposit address* (W..., CAP-0084).
//! Deposits are attributed to customers **on-chain**, so per-customer balances
//! are auditable by anyone and can be reconciled against the tokens the vault
//! actually holds.

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, BytesN,
    Env, MuxedAddress, String,
};

mod strkey;

// TTL management: ~1 day = 17,280 ledgers (5s ledgers).
const DAY_LEDGERS: u32 = 17_280;
const BUMP_THRESHOLD: u32 = 30 * DAY_LEDGERS;
const BUMP_TO: u32 = 120 * DAY_LEDGERS;

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataKey {
    Admin,
    Operator,
    NextId,
    CustomerCount,
    Customer(u64),
    OwnerOf(u64),
    /// Credited balance of (customer mux id, token).
    Balance(u64, Address),
    /// Sum of all credited customer balances for a token.
    Liabilities(Address),
    /// Idempotency marker for an external credit reference.
    CreditRef(BytesN<32>),
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Customer {
    pub id: u64,
    pub owner: Address,
    pub label: String,
    /// The customer's W... muxed contract deposit address.
    pub deposit_address: String,
    pub registered_ledger: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reconciliation {
    pub token: Address,
    /// Tokens actually held by the vault (SAC balance of this contract).
    pub held: i128,
    /// Sum of credited customer balances.
    pub liabilities: i128,
    /// held - liabilities: received but not yet attributed (or donated).
    pub unattributed: i128,
    /// True when held >= liabilities.
    pub solvent: bool,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    InvalidAmount = 1,
    UnknownCustomer = 2,
    WrongVault = 3,
    MissingMuxId = 4,
    DuplicateRef = 6,
    InsufficientUnattributed = 7,
    InsufficientBalance = 8,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Registered {
    #[topic]
    pub id: u64,
    pub owner: Address,
    pub label: String,
    pub deposit_address: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Deposited {
    #[topic]
    pub id: u64,
    #[topic]
    pub token: Address,
    pub from: Address,
    pub amount: i128,
    pub balance: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credited {
    #[topic]
    pub id: u64,
    #[topic]
    pub token: Address,
    pub amount: i128,
    pub reference: BytesN<32>,
    pub balance: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Withdrawn {
    #[topic]
    pub id: u64,
    #[topic]
    pub token: Address,
    pub to: Address,
    pub amount: i128,
    pub balance: i128,
}

fn bump_instance(env: &Env) {
    env.storage().instance().extend_ttl(BUMP_THRESHOLD, BUMP_TO);
}

fn bump_persistent(env: &Env, key: &DataKey) {
    if env.storage().persistent().has(key) {
        env.storage()
            .persistent()
            .extend_ttl(key, BUMP_THRESHOLD, BUMP_TO);
    }
}

fn admin(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Admin).unwrap()
}

fn operator(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Operator).unwrap()
}

fn customer_exists(env: &Env, id: u64) -> bool {
    env.storage().persistent().has(&DataKey::Customer(id))
}

fn get_balance(env: &Env, id: u64, token: &Address) -> i128 {
    env.storage()
        .persistent()
        .get(&DataKey::Balance(id, token.clone()))
        .unwrap_or(0)
}

fn get_liabilities(env: &Env, token: &Address) -> i128 {
    env.storage()
        .persistent()
        .get(&DataKey::Liabilities(token.clone()))
        .unwrap_or(0)
}

/// Credit `amount` to customer `id` and increase token liabilities.
fn credit(env: &Env, id: u64, token: &Address, amount: i128) -> i128 {
    let new_balance = get_balance(env, id, token) + amount;
    let bkey = DataKey::Balance(id, token.clone());
    env.storage().persistent().set(&bkey, &new_balance);
    bump_persistent(env, &bkey);

    let lkey = DataKey::Liabilities(token.clone());
    let new_liab = get_liabilities(env, token) + amount;
    env.storage().persistent().set(&lkey, &new_liab);
    bump_persistent(env, &lkey);
    new_balance
}

#[contract]
pub struct MuxVault;

#[contractimpl]
impl MuxVault {
    /// `admin` registers customers; `operator` attests external deposits.
    pub fn __constructor(env: Env, admin: Address, operator: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Operator, &operator);
        env.storage().instance().set(&DataKey::NextId, &1u64);
        env.storage().instance().set(&DataKey::CustomerCount, &0u32);
    }

    /// Register a customer. Returns the customer's mux id. The customer's
    /// deposit address is the W... address formed by this vault's contract id
    /// and this mux id.
    pub fn register_customer(env: Env, owner: Address, label: String) -> u64 {
        admin(&env).require_auth();
        bump_instance(&env);
        let id: u64 = env.storage().instance().get(&DataKey::NextId).unwrap();
        let count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::CustomerCount)
            .unwrap();
        env.storage().instance().set(&DataKey::NextId, &(id + 1));
        env.storage()
            .instance()
            .set(&DataKey::CustomerCount, &(count + 1));

        let deposit_address =
            strkey::muxed_contract_strkey(&env, &env.current_contract_address(), id);
        let c = Customer {
            id,
            owner: owner.clone(),
            label: label.clone(),
            deposit_address: deposit_address.clone(),
            registered_ledger: env.ledger().sequence(),
        };
        let ckey = DataKey::Customer(id);
        env.storage().persistent().set(&ckey, &c);
        bump_persistent(&env, &ckey);
        let okey = DataKey::OwnerOf(id);
        env.storage().persistent().set(&okey, &owner);
        bump_persistent(&env, &okey);

        Registered {
            id,
            owner,
            label,
            deposit_address,
        }
        .publish(&env);
        id
    }

    /// W... deposit address of a registered customer, computed on-chain.
    pub fn deposit_address(env: Env, id: u64) -> Result<String, Error> {
        let c: Customer = env
            .storage()
            .persistent()
            .get(&DataKey::Customer(id))
            .ok_or(Error::UnknownCustomer)?;
        Ok(c.deposit_address)
    }

    /// Trustless deposit path. `from` authorizes; tokens are pulled into the
    /// vault and credited to the customer encoded in `to` (a W... address of
    /// this vault). Returns the customer's new balance.
    pub fn deposit(
        env: Env,
        from: Address,
        token: Address,
        amount: i128,
        to: MuxedAddress,
    ) -> Result<i128, Error> {
        from.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if to.address() != env.current_contract_address() {
            // A muxed account (M...) has a G address part, so it lands here too.
            return Err(Error::WrongVault);
        }
        let id = to.id().ok_or(Error::MissingMuxId)?;
        if !customer_exists(&env, id) {
            return Err(Error::UnknownCustomer);
        }
        bump_instance(&env);

        token::TokenClient::new(&env, &token).transfer(
            &from,
            MuxedAddress::from(env.current_contract_address()),
            &amount,
        );
        let balance = credit(&env, id, &token, amount);
        Deposited {
            id,
            token,
            from,
            amount,
            balance,
        }
        .publish(&env);
        Ok(balance)
    }

    /// Operator-attested path for tokens that arrived through a plain SAC
    /// `transfer` straight to a W... address (the vault code is not invoked
    /// in that case, so it cannot see the mux id itself).
    ///
    /// Safety rails enforced on-chain:
    /// * `reference` (the deposit transaction hash) can be credited only once;
    /// * the credited total can never exceed the tokens actually held, so
    ///   external credits can only attribute funds that are really there.
    pub fn credit_external(
        env: Env,
        token: Address,
        id: u64,
        amount: i128,
        reference: BytesN<32>,
    ) -> Result<i128, Error> {
        operator(&env).require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if !customer_exists(&env, id) {
            return Err(Error::UnknownCustomer);
        }
        let rkey = DataKey::CreditRef(reference.clone());
        if env.storage().persistent().has(&rkey) {
            return Err(Error::DuplicateRef);
        }
        let held = token::TokenClient::new(&env, &token).balance(&env.current_contract_address());
        let unattributed = held - get_liabilities(&env, &token);
        if amount > unattributed {
            return Err(Error::InsufficientUnattributed);
        }
        bump_instance(&env);
        env.storage().persistent().set(&rkey, &true);
        bump_persistent(&env, &rkey);

        let balance = credit(&env, id, &token, amount);
        Credited {
            id,
            token,
            amount,
            reference,
            balance,
        }
        .publish(&env);
        Ok(balance)
    }

    /// Customer withdraws their own credited balance to `to` (G/C/M/W).
    pub fn withdraw(
        env: Env,
        id: u64,
        token: Address,
        amount: i128,
        to: MuxedAddress,
    ) -> Result<i128, Error> {
        let okey = DataKey::OwnerOf(id);
        let owner: Address = env
            .storage()
            .persistent()
            .get(&okey)
            .ok_or(Error::UnknownCustomer)?;
        owner.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let bal = get_balance(&env, id, &token);
        if amount > bal {
            return Err(Error::InsufficientBalance);
        }
        bump_instance(&env);
        bump_persistent(&env, &okey);

        let new_balance = bal - amount;
        let bkey = DataKey::Balance(id, token.clone());
        env.storage().persistent().set(&bkey, &new_balance);
        bump_persistent(&env, &bkey);
        let lkey = DataKey::Liabilities(token.clone());
        let new_liab = get_liabilities(&env, &token) - amount;
        env.storage().persistent().set(&lkey, &new_liab);
        bump_persistent(&env, &lkey);

        token::TokenClient::new(&env, &token).transfer(
            &env.current_contract_address(),
            &to,
            &amount,
        );
        Withdrawn {
            id,
            token,
            to: to.address(),
            amount,
            balance: new_balance,
        }
        .publish(&env);
        Ok(new_balance)
    }

    pub fn balance(env: Env, id: u64, token: Address) -> i128 {
        get_balance(&env, id, &token)
    }

    pub fn customer(env: Env, id: u64) -> Result<Customer, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Customer(id))
            .ok_or(Error::UnknownCustomer)
    }

    pub fn customer_count(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::CustomerCount)
            .unwrap_or(0)
    }

    pub fn liabilities(env: Env, token: Address) -> i128 {
        get_liabilities(&env, &token)
    }

    pub fn is_credited(env: Env, reference: BytesN<32>) -> bool {
        env.storage()
            .persistent()
            .has(&DataKey::CreditRef(reference))
    }

    /// Compare tokens held by the vault with the sum of customer balances.
    pub fn reconcile(env: Env, token: Address) -> Reconciliation {
        let held = token::TokenClient::new(&env, &token).balance(&env.current_contract_address());
        let liabilities = get_liabilities(&env, &token);
        Reconciliation {
            token,
            held,
            liabilities,
            unattributed: held - liabilities,
            solvent: held >= liabilities,
        }
    }

    pub fn admin(env: Env) -> Address {
        admin(&env)
    }

    pub fn operator(env: Env) -> Address {
        operator(&env)
    }

    /// Rotate the operator key (admin only).
    pub fn set_operator(env: Env, new_operator: Address) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::Operator, &new_operator);
    }
}

mod test;
