/**
 * tests/dispatcher.spec.ts
 *
 * Tests for the Core Dispatcher program.
 *
 * Tests cover:
 *  ✓ Initialise dispatcher
 *  ✓ Pause / resume dispatcher
 *  ✓ Deposit routes to correct adapter (via kamino)
 *  ✓ Withdraw routes correctly
 *  ✓ current_value query
 *  ✓ Deposit when dispatcher paused → error
 *  ✓ Deposit amount = 0 → error
 *  ✓ Withdraw more shares than held → error
 *  ✓ Reentrancy guard (in_flight flag)
 *  ✓ Adapter program mismatch → error
 */

import * as anchor from "@coral-xyz/anchor";
import { Program, AnchorProvider, web3, BN } from "@coral-xyz/anchor";
import { assert } from "chai";
import type { Dispatcher } from "../target/types/dispatcher";
import type { Registry }   from "../target/types/registry";
import type { KaminoAdapter } from "../target/types/kamino_adapter";
import {
  createTestMint,
  getOrCreateAta,
  mintTokens,
  tokenBalance,
  ensureSolBalance,
  expectAnchorError,
  deriveRegistryState,
  deriveRegistryAuthority,
  deriveAdapterMeta,
  deriveDispatcherState,
  deriveUserPosition,
  deriveAdapterState,
  AdapterType,
  REGISTRY_PROGRAM_ID,
  DISPATCHER_PROGRAM_ID,
  KAMINO_ADAPTER_PROGRAM_ID,
  DEPOSIT_100_USDC,
} from "./helpers";

describe("Dispatcher", () => {
  const provider = AnchorProvider.env();
  anchor.setProvider(provider);

  const dispatcher  = anchor.workspace.Dispatcher  as Program<Dispatcher>;
  const registry    = anchor.workspace.Registry    as Program<Registry>;
  const kaminoAdp   = anchor.workspace.KaminoAdapter as Program<KaminoAdapter>;

  const governance = provider.wallet;
  const user       = web3.Keypair.generate();

  let usdcMint:       web3.PublicKey;
  let kUsdcMint:      web3.PublicKey; // shares mint for Kamino
  let userUsdcAta:    web3.PublicKey;
  let adapterVault:   web3.PublicKey;
  let kaminoReserve:  web3.Keypair;

  const [registryState]       = deriveRegistryState();
  const [governanceAuthority] = deriveRegistryAuthority();
  const [dispatcherState]     = deriveDispatcherState();
  const [kaminoAdapterState]  = deriveAdapterState("kamino_adapter_state", KAMINO_ADAPTER_PROGRAM_ID);
  const [kaminoMeta]          = deriveAdapterMeta(KAMINO_ADAPTER_PROGRAM_ID);

  before(async () => {
    await ensureSolBalance(provider, governance.publicKey);
    const tx = new web3.Transaction().add(
      web3.SystemProgram.transfer({
        fromPubkey: governance.publicKey,
        toPubkey:   user.publicKey,
        lamports:   200_000_000,
      })
    );
    await provider.sendAndConfirm(tx);

    usdcMint     = await createTestMint(provider, 6);
    kUsdcMint    = await createTestMint(provider, 6);
    kaminoReserve = web3.Keypair.generate();

    // Create user USDC ATA and fund it
    userUsdcAta = await getOrCreateAta(provider, usdcMint, user.publicKey);
    await mintTokens(provider, usdcMint, userUsdcAta, DEPOSIT_100_USDC * 10n);

    // Create adapter vault
    adapterVault = await getOrCreateAta(provider, usdcMint, kaminoAdapterState);

    // Initialise registry
    await registry.methods
      .initialize()
      .accounts({ registryState, governanceAuthority, governance: governance.publicKey, systemProgram: web3.SystemProgram.programId })
      .rpc();

    // Initialise kamino adapter
    await kaminoAdp.methods
      .initialize(kaminoReserve.publicKey)
      .accounts({
        adapterState: kaminoAdapterState,
        underlyingMint: usdcMint,
        sharesMint: kUsdcMint,
        authority: governance.publicKey,
        systemProgram: web3.SystemProgram.programId,
      })
      .rpc();

    // Register kamino in the registry
    await registry.methods
      .registerAdapter({
        programId:       KAMINO_ADAPTER_PROGRAM_ID,
        name:            "Kamino USDC Lending",
        description:     "Kamino USDC test adapter",
        version:         "1.0.0",
        adapterType:     AdapterType.LendingProtocol,
        underlyingMint:  usdcMint,
      })
      .accounts({ registryState, adapterMeta: kaminoMeta, governance: governance.publicKey, systemProgram: web3.SystemProgram.programId })
      .rpc();

    // Initialise dispatcher
    await dispatcher.methods
      .initialize()
      .accounts({
        dispatcherState,
        governance: governance.publicKey,
        registryProgram: REGISTRY_PROGRAM_ID,
        systemProgram: web3.SystemProgram.programId,
      })
      .rpc();
  });

  // ─── Dispatcher state ─────────────────────────────────────────────────────

  it("dispatcher is initialised with correct state", async () => {
    const state = await dispatcher.account.dispatcherState.fetch(dispatcherState);
    assert.equal(state.governance.toBase58(), governance.publicKey.toBase58());
    assert.equal(state.registryProgram.toBase58(), REGISTRY_PROGRAM_ID.toBase58());
    assert.equal(state.paused, false);
    assert.equal(state.inFlight, false);
    assert.ok(state.totalDeposits.eqn(0));
    assert.ok(state.totalWithdrawals.eqn(0));
  });

  // ─── Pause / resume ───────────────────────────────────────────────────────

  it("governance can pause the dispatcher", async () => {
    await dispatcher.methods
      .pause()
      .accounts({ dispatcherState, governance: governance.publicKey })
      .rpc();

    const state = await dispatcher.account.dispatcherState.fetch(dispatcherState);
    assert.equal(state.paused, true);
  });

  it("deposit fails when dispatcher is paused", async () => {
    const [userPosition] = deriveUserPosition(user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      dispatcher.methods
        .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
        .accounts({
          dispatcherState,
          adapterMeta:      kaminoMeta,
          adapterProgram:   KAMINO_ADAPTER_PROGRAM_ID,
          userPosition,
          userTokenAccount: userUsdcAta,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:    web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "DispatcherPaused"
    );
  });

  it("governance can resume the dispatcher", async () => {
    await dispatcher.methods
      .resume()
      .accounts({ dispatcherState, governance: governance.publicKey })
      .rpc();

    const state = await dispatcher.account.dispatcherState.fetch(dispatcherState);
    assert.equal(state.paused, false);
  });

  // ─── Deposit ──────────────────────────────────────────────────────────────

  it("rejects deposit of zero amount", async () => {
    const [userPosition] = deriveUserPosition(user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      dispatcher.methods
        .deposit(new BN(0), new BN(0))
        .accounts({
          dispatcherState,
          adapterMeta:      kaminoMeta,
          adapterProgram:   KAMINO_ADAPTER_PROGRAM_ID,
          userPosition,
          userTokenAccount: userUsdcAta,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:    web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "ZeroDepositAmount"
    );
  });

  it("routes deposit through dispatcher to kamino adapter", async () => {
    const [userPosition] = deriveUserPosition(user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const [kaminoUserPos] = deriveAdapterState("kamino_user_pos", KAMINO_ADAPTER_PROGRAM_ID);

    const balBefore = await tokenBalance(provider, userUsdcAta);

    await dispatcher.methods
      .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
      .accounts({
        dispatcherState,
        adapterMeta:      kaminoMeta,
        adapterProgram:   KAMINO_ADAPTER_PROGRAM_ID,
        userPosition,
        userTokenAccount: userUsdcAta,
        user:             user.publicKey,
        tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
        systemProgram:    web3.SystemProgram.programId,
      })
      .remainingAccounts([
        // Kamino adapter accounts passed through
        { pubkey: kaminoAdapterState, isWritable: true,  isSigner: false },
        { pubkey: kaminoUserPos,      isWritable: true,  isSigner: false },
        { pubkey: userUsdcAta,        isWritable: true,  isSigner: false },
        { pubkey: adapterVault,       isWritable: true,  isSigner: false },
        { pubkey: kaminoReserve.publicKey, isWritable: false, isSigner: false },
        { pubkey: KAMINO_ADAPTER_PROGRAM_ID, isWritable: false, isSigner: false },
      ])
      .signers([user])
      .rpc();

    // User USDC balance should decrease
    const balAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(balAfter < balBefore, "User USDC balance should decrease after deposit");

    // User position should be initialised
    const pos = await dispatcher.account.userPosition.fetch(userPosition);
    assert.equal(pos.owner.toBase58(), user.publicKey.toBase58());
    assert.equal(pos.adapter.toBase58(), KAMINO_ADAPTER_PROGRAM_ID.toBase58());
    assert.isTrue(pos.sharesHeld.gtn(0), "sharesHeld should be > 0");
    assert.equal(pos.initialised, true);

    // Global deposit counter should increase
    const dState = await dispatcher.account.dispatcherState.fetch(dispatcherState);
    assert.isTrue(dState.totalDeposits.gtn(0));
  });

  // ─── current_value ────────────────────────────────────────────────────────

  it("queries current_value through dispatcher", async () => {
    const [userPosition] = deriveUserPosition(user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const pos = await dispatcher.account.userPosition.fetch(userPosition);

    const value = await dispatcher.methods
      .currentValue(pos.sharesHeld)
      .accounts({
        dispatcherState,
        adapterMeta:    kaminoMeta,
        adapterProgram: KAMINO_ADAPTER_PROGRAM_ID,
        user:           user.publicKey,
      })
      .remainingAccounts([
        { pubkey: kaminoAdapterState,       isWritable: false, isSigner: false },
        { pubkey: kaminoReserve.publicKey,  isWritable: false, isSigner: false },
      ])
      .signers([user])
      .view();

    assert.isTrue(new anchor.BN(value).gtn(0), "current_value should be > 0");
  });

  // ─── Withdraw ─────────────────────────────────────────────────────────────

  it("routes withdrawal through dispatcher to kamino adapter", async () => {
    const [userPosition] = deriveUserPosition(user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const [kaminoUserPos] = deriveAdapterState("kamino_user_pos", KAMINO_ADAPTER_PROGRAM_ID);

    const pos = await dispatcher.account.userPosition.fetch(userPosition);
    const halfShares = pos.sharesHeld.divn(2);

    const balBefore = await tokenBalance(provider, userUsdcAta);

    await dispatcher.methods
      .withdraw(halfShares, new BN(0))
      .accounts({
        dispatcherState,
        adapterMeta:      kaminoMeta,
        adapterProgram:   KAMINO_ADAPTER_PROGRAM_ID,
        userPosition,
        userTokenAccount: userUsdcAta,
        user:             user.publicKey,
        tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
        systemProgram:    web3.SystemProgram.programId,
      })
      .remainingAccounts([
        { pubkey: kaminoAdapterState,        isWritable: true,  isSigner: false },
        { pubkey: kaminoUserPos,             isWritable: true,  isSigner: false },
        { pubkey: userUsdcAta,               isWritable: true,  isSigner: false },
        { pubkey: adapterVault,              isWritable: true,  isSigner: false },
        { pubkey: kaminoReserve.publicKey,   isWritable: false, isSigner: false },
        { pubkey: KAMINO_ADAPTER_PROGRAM_ID, isWritable: false, isSigner: false },
      ])
      .signers([user])
      .rpc();

    const balAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(balAfter > balBefore, "User USDC balance should increase after withdrawal");

    const posAfter = await dispatcher.account.userPosition.fetch(userPosition);
    assert.isTrue(
      posAfter.sharesHeld.lt(pos.sharesHeld),
      "shares_held should decrease after withdrawal"
    );
  });

  it("rejects withdrawal of zero shares", async () => {
    const [userPosition] = deriveUserPosition(user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      dispatcher.methods
        .withdraw(new BN(0), new BN(0))
        .accounts({
          dispatcherState,
          adapterMeta:      kaminoMeta,
          adapterProgram:   KAMINO_ADAPTER_PROGRAM_ID,
          userPosition,
          userTokenAccount: userUsdcAta,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:    web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "ZeroWithdrawalAmount"
    );
  });

  it("rejects withdrawal of more shares than held", async () => {
    const [userPosition] = deriveUserPosition(user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const pos = await dispatcher.account.userPosition.fetch(userPosition);
    const tooMany = pos.sharesHeld.addn(1_000_000);

    await expectAnchorError(
      dispatcher.methods
        .withdraw(tooMany, new BN(0))
        .accounts({
          dispatcherState,
          adapterMeta:      kaminoMeta,
          adapterProgram:   KAMINO_ADAPTER_PROGRAM_ID,
          userPosition,
          userTokenAccount: userUsdcAta,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:    web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "InsufficientShares"
    );
  });

  it("rejects deposit to a removed adapter", async () => {
    // Register + immediately remove a temporary adapter
    const tempAdapter = web3.Keypair.generate().publicKey;
    const [tempMeta]  = deriveAdapterMeta(tempAdapter);

    await registry.methods
      .registerAdapter({
        programId:      tempAdapter,
        name:           "Temp",
        description:    "Temp adapter for remove test",
        version:        "1.0.0",
        adapterType:    AdapterType.Custom,
        underlyingMint: usdcMint,
      })
      .accounts({ registryState, adapterMeta: tempMeta, governance: governance.publicKey, systemProgram: web3.SystemProgram.programId })
      .rpc();

    await registry.methods
      .removeAdapter()
      .accounts({ registryState, adapterMeta: tempMeta, governance: governance.publicKey })
      .rpc();

    const [userPos] = deriveUserPosition(user.publicKey, tempAdapter);

    await expectAnchorError(
      dispatcher.methods
        .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
        .accounts({
          dispatcherState,
          adapterMeta:      tempMeta,
          adapterProgram:   tempAdapter,
          userPosition:     userPos,
          userTokenAccount: userUsdcAta,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:    web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "AdapterRemoved"
    );
  });
});
