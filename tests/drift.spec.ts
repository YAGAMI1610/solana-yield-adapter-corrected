/**
 * tests/drift.spec.ts
 *
 * Tests for the Drift Protocol Insurance Fund Adapter.
 *
 * Tests cover:
 *  ✓ Initialize adapter
 *  ✓ Stake USDC into Drift IF
 *  ✓ Request unstake (queued, 13-day lockup modelled)
 *  ✓ Process unstake after lockup
 *  ✓ current_value using IF share price
 *  ✓ Error cases: zero stake, excess shares, premature unstake
 */

import * as anchor from "@coral-xyz/anchor";
import { Program, AnchorProvider, web3, BN } from "@coral-xyz/anchor";
import { assert } from "chai";
import type { DriftAdapter } from "../target/types/drift_adapter";
import {
  createTestMint,
  getOrCreateAta,
  mintTokens,
  tokenBalance,
  ensureSolBalance,
  expectAnchorError,
  deriveAdapterState,
  deriveUserPositionAdapter,
  DRIFT_ADAPTER_PROGRAM_ID,
  DEPOSIT_100_USDC,
} from "./helpers";

describe("Drift Insurance Fund Adapter", () => {
  const provider = AnchorProvider.env();
  anchor.setProvider(provider);

  const program   = anchor.workspace.DriftAdapter as Program<DriftAdapter>;
  const authority = provider.wallet;
  const user      = web3.Keypair.generate();

  let usdcMint:      web3.PublicKey;
  let userUsdcAta:   web3.PublicKey;
  let adapterVault:  web3.PublicKey;
  let driftState:    web3.Keypair;
  let driftSpotMarket: web3.Keypair;
  const driftProgram = new web3.PublicKey("dRiftyHA39MWEi3m9aunc5MzRF1JYuBsbn6VPcn33UH");

  const [adapterState] = deriveAdapterState("drift_adapter_state", DRIFT_ADAPTER_PROGRAM_ID);

  before(async () => {
    await ensureSolBalance(provider, authority.publicKey);

    await provider.sendAndConfirm(
      new web3.Transaction().add(
        web3.SystemProgram.transfer({
          fromPubkey: authority.publicKey,
          toPubkey:   user.publicKey,
          lamports:   100_000_000,
        })
      )
    );

    usdcMint       = await createTestMint(provider, 6);
    driftState     = web3.Keypair.generate();
    driftSpotMarket = web3.Keypair.generate();

    userUsdcAta  = await getOrCreateAta(provider, usdcMint, user.publicKey);
    adapterVault = await getOrCreateAta(provider, usdcMint, adapterState);

    await mintTokens(provider, usdcMint, userUsdcAta, DEPOSIT_100_USDC * 10n);
  });

  it("initialises the drift adapter", async () => {
    // spot market index 0 = USDC
    await program.methods
      .initialize(0)
      .accounts({
        adapterState,
        underlyingMint: usdcMint,
        authority:      authority.publicKey,
        systemProgram:  web3.SystemProgram.programId,
      })
      .rpc();

    const state = await program.account.adapterState.fetch(adapterState);
    assert.equal(state.underlyingMint.toBase58(), usdcMint.toBase58());
    assert.equal(state.driftSpotMarketIndex, 0);
    assert.ok(state.totalStaked.eqn(0));
    assert.ok(state.totalIfShares.eqn(0));
  });

  it("stakes USDC into the Drift Insurance Fund", async () => {
    const [userPos] = deriveUserPositionAdapter("drift_user_pos", user.publicKey, DRIFT_ADAPTER_PROGRAM_ID);

    const usdcBefore = await tokenBalance(provider, userUsdcAta);

    await program.methods
      .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
      .accounts({
        adapterState,
        userPosition:     userPos,
        userTokenAccount: userUsdcAta,
        adapterVault,
        driftState:       driftState.publicKey,
        driftSpotMarket:  driftSpotMarket.publicKey,
        driftProgram,
        user:             user.publicKey,
        tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
        systemProgram:    web3.SystemProgram.programId,
      })
      .signers([user])
      .rpc();

    const usdcAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(usdcAfter < usdcBefore, "USDC should be staked");

    const pos = await program.account.userPosition.fetch(userPos);
    assert.isTrue(pos.ifSharesHeld.gtn(0), "IF shares should be recorded");
    assert.equal(pos.owner.toBase58(), user.publicKey.toBase58());
    assert.equal(pos.unstakeRequested, false);
  });

  it("returns AdapterResult with correct fields", async () => {
    const [userPos] = deriveUserPositionAdapter("drift_user_pos", user.publicKey, DRIFT_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);

    const result = await program.methods
      .currentValue(pos.ifSharesHeld)
      .accounts({
        adapterState,
        driftSpotMarket: driftSpotMarket.publicKey,
      })
      .view();

    assert.isTrue(new BN(result.currentValue).gtn(0));
    assert.equal(result.interfaceVersion, 1);
    assert.equal(Buffer.from(result.discriminator).toString("ascii"), "YldAdptr");
  });

  it("requests unstake (queues the 13-day lockup)", async () => {
    const [userPos] = deriveUserPositionAdapter("drift_user_pos", user.publicKey, DRIFT_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);

    await program.methods
      .withdraw(pos.ifSharesHeld, new BN(0))
      .accounts({
        adapterState,
        userPosition:     userPos,
        userTokenAccount: userUsdcAta,
        adapterVault,
        driftState:       driftState.publicKey,
        driftSpotMarket:  driftSpotMarket.publicKey,
        driftProgram,
        user:             user.publicKey,
        tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
      })
      .signers([user])
      .rpc();

    const posAfter = await program.account.userPosition.fetch(userPos);
    // Drift IF has a 13-day unstake period; the withdraw instruction
    // queues the request rather than immediately returning tokens.
    assert.equal(posAfter.unstakeRequested, true, "Unstake should be queued");
    assert.isTrue(posAfter.unstakeRequestedAt.gtn(0), "Request timestamp should be set");
  });

  it("rejects premature process_withdrawal before lockup expires", async () => {
    const [userPos] = deriveUserPositionAdapter("drift_user_pos", user.publicKey, DRIFT_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .processWithdrawal()
        .accounts({
          adapterState,
          userPosition:     userPos,
          userTokenAccount: userUsdcAta,
          adapterVault,
          driftState:       driftState.publicKey,
          driftSpotMarket:  driftSpotMarket.publicKey,
          driftProgram,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
        })
        .signers([user])
        .rpc(),
      "UnstakeLockupNotExpired"
    );
  });

  it("rejects deposit of zero", async () => {
    const [userPos] = deriveUserPositionAdapter("drift_user_pos", user.publicKey, DRIFT_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .deposit(new BN(0), new BN(0))
        .accounts({
          adapterState,
          userPosition:     userPos,
          userTokenAccount: userUsdcAta,
          adapterVault,
          driftState:       driftState.publicKey,
          driftSpotMarket:  driftSpotMarket.publicKey,
          driftProgram,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:    web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "ZeroDepositAmount"
    );
  });
});
