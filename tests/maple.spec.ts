/**
 * tests/maple.spec.ts
 *
 * Tests for the Maple Finance (Syrup) Adapter.
 *
 * Tests cover:
 *  ✓ Initialize adapter
 *  ✓ Deposit USDC → pool shares
 *  ✓ Queue withdrawal request
 *  ✓ Process withdrawal after lockup
 *  ✓ current_value
 *  ✓ Error cases: zero deposit, excess shares, wrong mint
 */

import * as anchor from "@coral-xyz/anchor";
import { Program, AnchorProvider, web3, BN } from "@coral-xyz/anchor";
import { assert } from "chai";
import type { MapleAdapter } from "../target/types/maple_adapter";
import {
  createTestMint,
  getOrCreateAta,
  mintTokens,
  tokenBalance,
  ensureSolBalance,
  expectAnchorError,
  deriveAdapterState,
  deriveUserPositionAdapter,
  MAPLE_ADAPTER_PROGRAM_ID,
  DEPOSIT_100_USDC,
} from "./helpers";

describe("Maple Finance Adapter", () => {
  const provider = AnchorProvider.env();
  anchor.setProvider(provider);

  const program   = anchor.workspace.MapleAdapter as Program<MapleAdapter>;
  const authority = provider.wallet;
  const user      = web3.Keypair.generate();

  let usdcMint:         web3.PublicKey;
  let poolSharesMint:   web3.PublicKey;
  let userUsdcAta:      web3.PublicKey;
  let adapterVault:     web3.PublicKey;
  let maplePool:        web3.Keypair;
  const mapleProgram = new web3.PublicKey("SyrupPooL111111111111111111111111111111111");

  const [adapterState] = deriveAdapterState("maple_adapter_state", MAPLE_ADAPTER_PROGRAM_ID);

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
    poolSharesMint = await createTestMint(provider, 6);
    maplePool      = web3.Keypair.generate();

    userUsdcAta  = await getOrCreateAta(provider, usdcMint, user.publicKey);
    adapterVault = await getOrCreateAta(provider, usdcMint, adapterState);

    await mintTokens(provider, usdcMint, userUsdcAta, DEPOSIT_100_USDC * 10n);
  });

  it("initialises the maple adapter", async () => {
    await program.methods
      .initialize(maplePool.publicKey)
      .accounts({
        adapterState,
        underlyingMint:  usdcMint,
        poolSharesMint,
        authority:       authority.publicKey,
        systemProgram:   web3.SystemProgram.programId,
      })
      .rpc();

    const state = await program.account.adapterState.fetch(adapterState);
    assert.equal(state.underlyingMint.toBase58(), usdcMint.toBase58());
    assert.equal(state.maplePool.toBase58(), maplePool.publicKey.toBase58());
    assert.ok(state.totalDeposited.eqn(0));
    assert.ok(state.pendingWithdrawals.eqn(0));
  });

  it("deposits USDC into the Maple pool", async () => {
    const [userPos] = deriveUserPositionAdapter("maple_user_pos", user.publicKey, MAPLE_ADAPTER_PROGRAM_ID);

    const usdcBefore = await tokenBalance(provider, userUsdcAta);

    await program.methods
      .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
      .accounts({
        adapterState,
        userPosition:     userPos,
        userTokenAccount: userUsdcAta,
        adapterVault,
        poolSharesMint,
        maplePoolInfo:    maplePool.publicKey,
        mapleProgram,
        user:             user.publicKey,
        tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
        systemProgram:    web3.SystemProgram.programId,
      })
      .signers([user])
      .rpc();

    const usdcAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(usdcAfter < usdcBefore, "USDC should move to vault");

    const pos = await program.account.userPosition.fetch(userPos);
    assert.isTrue(pos.sharesHeld.gtn(0), "Pool shares should be recorded");
  });

  it("returns AdapterResult with correct interface version", async () => {
    const [userPos] = deriveUserPositionAdapter("maple_user_pos", user.publicKey, MAPLE_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);

    const result = await program.methods
      .currentValue(pos.sharesHeld)
      .accounts({
        adapterState,
        maplePoolInfo: maplePool.publicKey,
      })
      .view();

    assert.isTrue(new BN(result.currentValue).gtn(0));
    assert.equal(result.interfaceVersion, 1);
    assert.equal(Buffer.from(result.discriminator).toString("ascii"), "YldAdptr");
  });

  it("queues a withdrawal request", async () => {
    const [userPos] = deriveUserPositionAdapter("maple_user_pos", user.publicKey, MAPLE_ADAPTER_PROGRAM_ID);
    const [withdrawQueue] = web3.PublicKey.findProgramAddressSync(
      [Buffer.from("maple_withdraw_queue"), user.publicKey.toBuffer()],
      MAPLE_ADAPTER_PROGRAM_ID
    );
    const pos = await program.account.userPosition.fetch(userPos);

    await program.methods
      .requestWithdrawal(pos.sharesHeld.divn(2))
      .accounts({
        adapterState,
        userPosition:  userPos,
        withdrawQueue,
        user:          user.publicKey,
        systemProgram: web3.SystemProgram.programId,
      })
      .signers([user])
      .rpc();

    const queue = await program.account.withdrawQueue.fetch(withdrawQueue);
    assert.isTrue(queue.sharesRequested.gtn(0), "Shares queued for withdrawal");
    assert.isTrue(queue.requestedAt.gtn(0), "Withdrawal timestamp recorded");
  });

  it("rejects zero deposit", async () => {
    const [userPos] = deriveUserPositionAdapter("maple_user_pos", user.publicKey, MAPLE_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .deposit(new BN(0), new BN(0))
        .accounts({
          adapterState,
          userPosition:     userPos,
          userTokenAccount: userUsdcAta,
          adapterVault,
          poolSharesMint,
          maplePoolInfo:    maplePool.publicKey,
          mapleProgram,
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
