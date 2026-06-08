/**
 * tests/marginfi.spec.ts
 *
 * Comprehensive tests for the MarginFi USDC Lending Adapter.
 *
 * Tests cover:
 *  ✓ Initialize adapter with group + bank params
 *  ✓ Deposit USDC → internal share accounting
 *  ✓ Deposit zero → error
 *  ✓ Mint mismatch → error
 *  ✓ Withdraw shares → receive USDC
 *  ✓ Withdraw more than held → error
 *  ✓ current_value uses asset share value
 *  ✓ AdapterResult discriminator is correct
 */

import * as anchor from "@coral-xyz/anchor";
import { Program, AnchorProvider, web3, BN } from "@coral-xyz/anchor";
import { assert } from "chai";
import type { MarginfiAdapter } from "../target/types/marginfi_adapter";
import {
  createTestMint,
  getOrCreateAta,
  mintTokens,
  tokenBalance,
  ensureSolBalance,
  expectAnchorError,
  deriveAdapterState,
  deriveUserPositionAdapter,
  MARGINFI_ADAPTER_PROGRAM_ID,
  DEPOSIT_100_USDC,
} from "./helpers";

describe("MarginFi Adapter", () => {
  const provider = AnchorProvider.env();
  anchor.setProvider(provider);

  const program   = anchor.workspace.MarginfiAdapter as Program<MarginfiAdapter>;
  const authority = provider.wallet;
  const user      = web3.Keypair.generate();

  let usdcMint:        web3.PublicKey;
  let wrongMint:       web3.PublicKey;
  let userUsdcAta:     web3.PublicKey;
  let userWrongAta:    web3.PublicKey;
  let adapterVault:    web3.PublicKey;
  let marginfiGroup:   web3.Keypair;
  let marginfiBank:    web3.Keypair;
  let marginfiProgram: web3.PublicKey; // fake for localnet

  const [adapterState] = deriveAdapterState("marginfi_adapter_state", MARGINFI_ADAPTER_PROGRAM_ID);

  before(async () => {
    await ensureSolBalance(provider, authority.publicKey);

    const tx = new web3.Transaction().add(
      web3.SystemProgram.transfer({
        fromPubkey: authority.publicKey,
        toPubkey:   user.publicKey,
        lamports:   100_000_000,
      })
    );
    await provider.sendAndConfirm(tx);

    usdcMint     = await createTestMint(provider, 6);
    wrongMint    = await createTestMint(provider, 6);
    marginfiGroup  = web3.Keypair.generate();
    marginfiBank   = web3.Keypair.generate();
    marginfiProgram = new web3.PublicKey("MFv2hWf31Z9kbCa1snEPdcgp7nZCrq4znRWwomJfQiX");

    userUsdcAta  = await getOrCreateAta(provider, usdcMint,  user.publicKey);
    userWrongAta = await getOrCreateAta(provider, wrongMint, user.publicKey);
    adapterVault = await getOrCreateAta(provider, usdcMint,  adapterState);

    await mintTokens(provider, usdcMint,  userUsdcAta,  DEPOSIT_100_USDC * 10n);
    await mintTokens(provider, wrongMint, userWrongAta, DEPOSIT_100_USDC * 10n);
  });

  // ─── Initialize ───────────────────────────────────────────────────────────

  it("initialises with marginfi group and bank", async () => {
    await program.methods
      .initialize(marginfiGroup.publicKey, marginfiBank.publicKey)
      .accounts({
        adapterState,
        underlyingMint: usdcMint,
        authority:      authority.publicKey,
        systemProgram:  web3.SystemProgram.programId,
      })
      .rpc();

    const state = await program.account.adapterState.fetch(adapterState);
    assert.equal(state.underlyingMint.toBase58(), usdcMint.toBase58());
    assert.equal(state.marginfiGroup.toBase58(),  marginfiGroup.publicKey.toBase58());
    assert.equal(state.marginfiBank.toBase58(),   marginfiBank.publicKey.toBase58());
    assert.ok(state.totalDeposits.eqn(0));
    assert.ok(state.totalShares.eqn(0));
  });

  // ─── Deposit ──────────────────────────────────────────────────────────────

  it("rejects deposit with wrong mint", async () => {
    const [userPos] = deriveUserPositionAdapter("marginfi_user_pos", user.publicKey, MARGINFI_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
        .accounts({
          adapterState,
          userPosition:     userPos,
          userTokenAccount: userWrongAta,
          adapterVault,
          marginfiGroup:    marginfiGroup.publicKey,
          marginfiBank:     marginfiBank.publicKey,
          marginfiProgram,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:    web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "TokenMintMismatch"
    );
  });

  it("deposits USDC and records internal shares", async () => {
    const [userPos] = deriveUserPositionAdapter("marginfi_user_pos", user.publicKey, MARGINFI_ADAPTER_PROGRAM_ID);

    const usdcBefore = await tokenBalance(provider, userUsdcAta);

    await program.methods
      .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
      .accounts({
        adapterState,
        userPosition:      userPos,
        userTokenAccount:  userUsdcAta,
        adapterVault,
        marginfiGroup:     marginfiGroup.publicKey,
        marginfiBank:      marginfiBank.publicKey,
        marginfiProgram,
        user:              user.publicKey,
        tokenProgram:      anchor.utils.token.TOKEN_PROGRAM_ID,
        systemProgram:     web3.SystemProgram.programId,
      })
      .signers([user])
      .rpc();

    const usdcAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(usdcAfter < usdcBefore, "USDC should be transferred to vault");

    const pos = await program.account.userPosition.fetch(userPos);
    assert.isTrue(pos.sharesHeld.gtn(0), "Internal shares should be recorded");
    assert.equal(pos.owner.toBase58(), user.publicKey.toBase58());

    const state = await program.account.adapterState.fetch(adapterState);
    assert.isTrue(state.totalDeposits.gtn(0));
    assert.isTrue(state.totalShares.gtn(0));
  });

  it("rejects zero deposit", async () => {
    const [userPos] = deriveUserPositionAdapter("marginfi_user_pos", user.publicKey, MARGINFI_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .deposit(new BN(0), new BN(0))
        .accounts({
          adapterState,
          userPosition:     userPos,
          userTokenAccount: userUsdcAta,
          adapterVault,
          marginfiGroup:    marginfiGroup.publicKey,
          marginfiBank:     marginfiBank.publicKey,
          marginfiProgram,
          user:             user.publicKey,
          tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
          systemProgram:    web3.SystemProgram.programId,
        })
        .signers([user])
        .rpc(),
      "ZeroDepositAmount"
    );
  });

  // ─── current_value ────────────────────────────────────────────────────────

  it("returns correct AdapterResult from current_value", async () => {
    const [userPos] = deriveUserPositionAdapter("marginfi_user_pos", user.publicKey, MARGINFI_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);

    const result = await program.methods
      .currentValue(pos.sharesHeld)
      .accounts({
        adapterState,
        marginfiBank: marginfiBank.publicKey,
      })
      .view();

    assert.isTrue(new BN(result.currentValue).gtn(0));
    assert.equal(result.interfaceVersion, 1);
    // discriminator should be "YldAdptr" bytes
    assert.equal(
      Buffer.from(result.discriminator).toString("ascii"),
      "YldAdptr"
    );
  });

  // ─── Withdraw ─────────────────────────────────────────────────────────────

  it("withdraws shares and returns USDC to user", async () => {
    const [userPos] = deriveUserPositionAdapter("marginfi_user_pos", user.publicKey, MARGINFI_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);
    const halfShares = pos.sharesHeld.divn(2);

    const usdcBefore = await tokenBalance(provider, userUsdcAta);

    await program.methods
      .withdraw(halfShares, new BN(0))
      .accounts({
        adapterState,
        userPosition:      userPos,
        userTokenAccount:  userUsdcAta,
        adapterVault,
        marginfiBank:      marginfiBank.publicKey,
        marginfiProgram,
        user:              user.publicKey,
        tokenProgram:      anchor.utils.token.TOKEN_PROGRAM_ID,
      })
      .signers([user])
      .rpc();

    const usdcAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(usdcAfter > usdcBefore, "USDC should return on withdrawal");

    const posAfter = await program.account.userPosition.fetch(userPos);
    assert.isTrue(posAfter.sharesHeld.lt(pos.sharesHeld), "Shares should decrease");
  });

  it("rejects withdrawal of more shares than held", async () => {
    const [userPos] = deriveUserPositionAdapter("marginfi_user_pos", user.publicKey, MARGINFI_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);
    const tooMany = pos.sharesHeld.addn(999_999);

    await expectAnchorError(
      program.methods
        .withdraw(tooMany, new BN(0))
        .accounts({
          adapterState,
          userPosition:      userPos,
          userTokenAccount:  userUsdcAta,
          adapterVault,
          marginfiBank:      marginfiBank.publicKey,
          marginfiProgram,
          user:              user.publicKey,
          tokenProgram:      anchor.utils.token.TOKEN_PROGRAM_ID,
        })
        .signers([user])
        .rpc(),
      "InsufficientShares"
    );
  });
});
