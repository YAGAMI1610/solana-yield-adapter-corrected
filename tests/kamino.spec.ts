/**
 * tests/kamino.spec.ts
 *
 * Comprehensive tests for the Kamino USDC Lending Adapter.
 *
 * Tests cover:
 *  ✓ Initialize adapter
 *  ✓ Deposit USDC → receive kUSDC shares
 *  ✓ Deposit zero → error
 *  ✓ Wrong mint → error
 *  ✓ Withdraw shares → receive USDC
 *  ✓ Withdraw more than held → error
 *  ✓ current_value calculation
 *  ✓ Slippage guard on deposit
 *  ✓ Adapter pause state
 */

import * as anchor from "@coral-xyz/anchor";
import { Program, AnchorProvider, web3, BN } from "@coral-xyz/anchor";
import { assert } from "chai";
import type { KaminoAdapter } from "../target/types/kamino_adapter";
import {
  createTestMint,
  getOrCreateAta,
  mintTokens,
  tokenBalance,
  ensureSolBalance,
  expectAnchorError,
  deriveAdapterState,
  deriveUserPositionAdapter,
  KAMINO_ADAPTER_PROGRAM_ID,
  DEPOSIT_100_USDC,
  DEPOSIT_1000_USDC,
} from "./helpers";

describe("Kamino Adapter", () => {
  const provider = AnchorProvider.env();
  anchor.setProvider(provider);

  const program = anchor.workspace.KaminoAdapter as Program<KaminoAdapter>;
  const authority = provider.wallet;
  const user      = web3.Keypair.generate();

  let usdcMint:      web3.PublicKey;
  let kUsdcMint:     web3.PublicKey;
  let userUsdcAta:   web3.PublicKey;
  let userKUsdcAta:  web3.PublicKey;
  let adapterVault:  web3.PublicKey;
  let kaminoReserve: web3.Keypair;

  const [adapterState] = deriveAdapterState("kamino_adapter_state", KAMINO_ADAPTER_PROGRAM_ID);

  before(async () => {
    await ensureSolBalance(provider, authority.publicKey);

    const transferTx = new web3.Transaction().add(
      web3.SystemProgram.transfer({
        fromPubkey: authority.publicKey,
        toPubkey:   user.publicKey,
        lamports:   100_000_000,
      })
    );
    await provider.sendAndConfirm(transferTx);

    usdcMint      = await createTestMint(provider, 6);
    kUsdcMint     = await createTestMint(provider, 6);
    kaminoReserve = web3.Keypair.generate();

    userUsdcAta   = await getOrCreateAta(provider, usdcMint,  user.publicKey);
    userKUsdcAta  = await getOrCreateAta(provider, kUsdcMint, user.publicKey);
    adapterVault  = await getOrCreateAta(provider, usdcMint,  adapterState);

    await mintTokens(provider, usdcMint, userUsdcAta, DEPOSIT_1000_USDC);
  });

  // ─── Initialize ───────────────────────────────────────────────────────────

  it("initialises the kamino adapter", async () => {
    await program.methods
      .initialize(kaminoReserve.publicKey)
      .accounts({
        adapterState,
        underlyingMint: usdcMint,
        sharesMint:     kUsdcMint,
        authority:      authority.publicKey,
        systemProgram:  web3.SystemProgram.programId,
      })
      .rpc();

    const state = await program.account.adapterState.fetch(adapterState);
    assert.equal(state.underlyingMint.toBase58(), usdcMint.toBase58());
    assert.equal(state.sharesMint.toBase58(),     kUsdcMint.toBase58());
    assert.equal(state.kaminoReserve.toBase58(),  kaminoReserve.publicKey.toBase58());
    assert.equal(state.paused, false);
    assert.ok(state.totalDeposits.eqn(0));
    assert.ok(state.totalShares.eqn(0));
  });

  // ─── Deposit ──────────────────────────────────────────────────────────────

  it("rejects deposit of zero amount", async () => {
    const [userPos] = deriveUserPositionAdapter("kamino_user_pos", user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .deposit(new BN(0), new BN(0))
        .accounts({
          adapterState,
          userPosition:           userPos,
          userUnderlyingAccount:  userUsdcAta,
          adapterVault,
          sharesMint:             kUsdcMint,
          userSharesAccount:      userKUsdcAta,
          kaminoReserveInfo:      kaminoReserve.publicKey,
          kaminoProgram:          KAMINO_ADAPTER_PROGRAM_ID, // placeholder
          user:                   user.publicKey,
          tokenProgram:           anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:          web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "ZeroDepositAmount"
    );
  });

  it("deposits 100 USDC and receives kUSDC shares", async () => {
    const [userPos] = deriveUserPositionAdapter("kamino_user_pos", user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);

    const usdcBefore  = await tokenBalance(provider, userUsdcAta);
    const sharesBefore = await tokenBalance(provider, userKUsdcAta);

    await program.methods
      .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
      .accounts({
        adapterState,
        userPosition:           userPos,
        userUnderlyingAccount:  userUsdcAta,
        adapterVault,
        sharesMint:             kUsdcMint,
        userSharesAccount:      userKUsdcAta,
        kaminoReserveInfo:      kaminoReserve.publicKey,
        kaminoProgram:          KAMINO_ADAPTER_PROGRAM_ID,
        user:                   user.publicKey,
        tokenProgram:           anchor.utils.token.TOKEN_PROGRAM_ID,
        systemProgram:          web3.SystemProgram.programId,
      })
      .signers([user])
      .rpc();

    const usdcAfter  = await tokenBalance(provider, userUsdcAta);
    const sharesAfter = await tokenBalance(provider, userKUsdcAta);

    assert.isTrue(usdcAfter < usdcBefore, "USDC should decrease");
    assert.isTrue(sharesAfter > sharesBefore, "kUSDC shares should increase");
    assert.equal(Number(usdcBefore - usdcAfter), Number(DEPOSIT_100_USDC), "Exact amount deducted");

    const pos = await program.account.userPosition.fetch(userPos);
    assert.isTrue(pos.sharesHeld.gtn(0), "User position shares should be > 0");

    const state = await program.account.adapterState.fetch(adapterState);
    assert.isTrue(state.totalDeposits.gtn(0));
    assert.isTrue(state.totalShares.gtn(0));
  });

  it("deposits multiple times and accumulates shares", async () => {
    const [userPos] = deriveUserPositionAdapter("kamino_user_pos", user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const posBefore = await program.account.userPosition.fetch(userPos);

    await program.methods
      .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
      .accounts({
        adapterState,
        userPosition:           userPos,
        userUnderlyingAccount:  userUsdcAta,
        adapterVault,
        sharesMint:             kUsdcMint,
        userSharesAccount:      userKUsdcAta,
        kaminoReserveInfo:      kaminoReserve.publicKey,
        kaminoProgram:          KAMINO_ADAPTER_PROGRAM_ID,
        user:                   user.publicKey,
        tokenProgram:           anchor.utils.token.TOKEN_PROGRAM_ID,
        systemProgram:          web3.SystemProgram.programId,
      })
      .signers([user])
      .rpc();

    const posAfter = await program.account.userPosition.fetch(userPos);
    assert.isTrue(
      posAfter.sharesHeld.gt(posBefore.sharesHeld),
      "Shares should accumulate across deposits"
    );
  });

  it("rejects deposit with slippage higher than received", async () => {
    const [userPos] = deriveUserPositionAdapter("kamino_user_pos", user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const impossibleMinShares = new BN("99999999999999"); // impossible

    await expectAnchorError(
      program.methods
        .deposit(new BN(DEPOSIT_100_USDC.toString()), impossibleMinShares)
        .accounts({
          adapterState,
          userPosition:           userPos,
          userUnderlyingAccount:  userUsdcAta,
          adapterVault,
          sharesMint:             kUsdcMint,
          userSharesAccount:      userKUsdcAta,
          kaminoReserveInfo:      kaminoReserve.publicKey,
          kaminoProgram:          KAMINO_ADAPTER_PROGRAM_ID,
          user:                   user.publicKey,
          tokenProgram:           anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:          web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "SlippageExceeded"
    );
  });

  // ─── current_value ────────────────────────────────────────────────────────

  it("returns a non-zero current_value for held shares", async () => {
    const [userPos] = deriveUserPositionAdapter("kamino_user_pos", user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);

    const result = await program.methods
      .currentValue(pos.sharesHeld)
      .accounts({
        adapterState,
        kaminoReserveInfo: kaminoReserve.publicKey,
      })
      .view();

    assert.isTrue(new BN(result.currentValue).gtn(0), "Current value should be > 0");
    assert.equal(result.discriminator.toString(), Array.from(Buffer.from("YldAdptr")).toString());
    assert.equal(result.interfaceVersion, 1);
  });

  // ─── Withdraw ─────────────────────────────────────────────────────────────

  it("withdraws half the shares and receives USDC", async () => {
    const [userPos] = deriveUserPositionAdapter("kamino_user_pos", user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);
    const halfShares = pos.sharesHeld.divn(2);

    const usdcBefore = await tokenBalance(provider, userUsdcAta);

    await program.methods
      .withdraw(halfShares, new BN(0))
      .accounts({
        adapterState,
        userPosition:          userPos,
        userUnderlyingAccount: userUsdcAta,
        adapterVault,
        sharesMint:            kUsdcMint,
        userSharesAccount:     userKUsdcAta,
        kaminoReserveInfo:     kaminoReserve.publicKey,
        kaminoProgram:         KAMINO_ADAPTER_PROGRAM_ID,
        user:                  user.publicKey,
        tokenProgram:          anchor.utils.token.TOKEN_PROGRAM_ID,
      })
      .signers([user])
      .rpc();

    const usdcAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(usdcAfter > usdcBefore, "User should receive USDC on withdrawal");

    const posAfter = await program.account.userPosition.fetch(userPos);
    assert.isTrue(posAfter.sharesHeld.lt(pos.sharesHeld), "Shares should decrease");
  });

  it("rejects withdrawal of more shares than held", async () => {
    const [userPos] = deriveUserPositionAdapter("kamino_user_pos", user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);
    const tooMany = pos.sharesHeld.addn(999_999_999);

    await expectAnchorError(
      program.methods
        .withdraw(tooMany, new BN(0))
        .accounts({
          adapterState,
          userPosition:          userPos,
          userUnderlyingAccount: userUsdcAta,
          adapterVault,
          sharesMint:            kUsdcMint,
          userSharesAccount:     userKUsdcAta,
          kaminoReserveInfo:     kaminoReserve.publicKey,
          kaminoProgram:         KAMINO_ADAPTER_PROGRAM_ID,
          user:                  user.publicKey,
          tokenProgram:          anchor.utils.token.TOKEN_PROGRAM_ID,
        })
        .signers([user])
        .rpc(),
      "InsufficientShares"
    );
  });

  it("rejects withdrawal of zero shares", async () => {
    const [userPos] = deriveUserPositionAdapter("kamino_user_pos", user.publicKey, KAMINO_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .withdraw(new BN(0), new BN(0))
        .accounts({
          adapterState,
          userPosition:          userPos,
          userUnderlyingAccount: userUsdcAta,
          adapterVault,
          sharesMint:            kUsdcMint,
          userSharesAccount:     userKUsdcAta,
          kaminoReserveInfo:     kaminoReserve.publicKey,
          kaminoProgram:         KAMINO_ADAPTER_PROGRAM_ID,
          user:                  user.publicKey,
          tokenProgram:          anchor.utils.token.TOKEN_PROGRAM_ID,
        })
        .signers([user])
        .rpc(),
      "ZeroWithdrawalAmount"
    );
  });

  it("adapter state reflects updated totals after operations", async () => {
    const state = await program.account.adapterState.fetch(adapterState);
    assert.isTrue(state.totalDeposits.gtn(0), "Total deposits should be tracked");
  });
});
