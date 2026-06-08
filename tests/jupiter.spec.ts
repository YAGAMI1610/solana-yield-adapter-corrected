/**
 * tests/jupiter.spec.ts
 *
 * Tests for the Jupiter Perpetuals LP Adapter.
 */

import * as anchor from "@coral-xyz/anchor";
import { Program, AnchorProvider, web3, BN } from "@coral-xyz/anchor";
import { assert } from "chai";
import type { JupiterAdapter } from "../target/types/jupiter_adapter";
import {
  createTestMint,
  getOrCreateAta,
  mintTokens,
  tokenBalance,
  ensureSolBalance,
  expectAnchorError,
  deriveAdapterState,
  deriveUserPositionAdapter,
  JUPITER_ADAPTER_PROGRAM_ID,
  DEPOSIT_100_USDC,
} from "./helpers";

describe("Jupiter LP Adapter", () => {
  const provider = AnchorProvider.env();
  anchor.setProvider(provider);

  const program   = anchor.workspace.JupiterAdapter as Program<JupiterAdapter>;
  const authority = provider.wallet;
  const user      = web3.Keypair.generate();

  let usdcMint:    web3.PublicKey;
  let lpMint:      web3.PublicKey;
  let userUsdcAta: web3.PublicKey;
  let userLpAta:   web3.PublicKey;
  let adapterVault: web3.PublicKey;
  let jlpPool:     web3.Keypair;
  const jupiterProgram = new web3.PublicKey("JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4");

  const [adapterState] = deriveAdapterState("jupiter_adapter_state", JUPITER_ADAPTER_PROGRAM_ID);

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

    usdcMint  = await createTestMint(provider, 6);
    lpMint    = await createTestMint(provider, 6);
    jlpPool   = web3.Keypair.generate();

    userUsdcAta  = await getOrCreateAta(provider, usdcMint, user.publicKey);
    userLpAta    = await getOrCreateAta(provider, lpMint,   user.publicKey);
    adapterVault = await getOrCreateAta(provider, usdcMint, adapterState);

    await mintTokens(provider, usdcMint, userUsdcAta, DEPOSIT_100_USDC * 10n);
  });

  it("initialises the jupiter adapter", async () => {
    await program.methods
      .initialize(jlpPool.publicKey)
      .accounts({
        adapterState,
        underlyingMint: usdcMint,
        lpMint,
        authority: authority.publicKey,
        systemProgram: web3.SystemProgram.programId,
      })
      .rpc();

    const state = await program.account.adapterState.fetch(adapterState);
    assert.equal(state.underlyingMint.toBase58(), usdcMint.toBase58());
    assert.equal(state.lpMint.toBase58(), lpMint.toBase58());
    assert.equal(state.jlpPool.toBase58(), jlpPool.publicKey.toBase58());
  });

  it("deposits USDC and receives JLP tokens", async () => {
    const [userPos] = deriveUserPositionAdapter("jupiter_user_pos", user.publicKey, JUPITER_ADAPTER_PROGRAM_ID);

    const usdcBefore = await tokenBalance(provider, userUsdcAta);

    await program.methods
      .deposit(new BN(DEPOSIT_100_USDC.toString()), new BN(0))
      .accounts({
        adapterState,
        userPosition:      userPos,
        userTokenAccount:  userUsdcAta,
        adapterVault,
        lpMint,
        jlpPoolInfo:       jlpPool.publicKey,
        jupiterProgram,
        user:              user.publicKey,
        tokenProgram:      anchor.utils.token.TOKEN_PROGRAM_ID,
        systemProgram:     web3.SystemProgram.programId,
      })
      .signers([user])
      .rpc();

    const usdcAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(usdcAfter < usdcBefore, "USDC should decrease");

    const pos = await program.account.userPosition.fetch(userPos);
    assert.isTrue(pos.lpTokens.gtn(0), "LP tokens should be recorded");
    assert.isTrue(pos.costBasis.gtn(0), "Cost basis should be tracked");
  });

  it("returns LP-priced current_value", async () => {
    const [userPos] = deriveUserPositionAdapter("jupiter_user_pos", user.publicKey, JUPITER_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);

    const result = await program.methods
      .currentValue(pos.lpTokens)
      .accounts({
        adapterState,
        jlpPoolInfo: jlpPool.publicKey,
      })
      .view();

    assert.isTrue(new BN(result.currentValue).gtn(0), "Value should reflect LP price");
    assert.equal(result.interfaceVersion, 1);
  });

  it("withdraws JLP tokens and receives USDC", async () => {
    const [userPos] = deriveUserPositionAdapter("jupiter_user_pos", user.publicKey, JUPITER_ADAPTER_PROGRAM_ID);
    const pos = await program.account.userPosition.fetch(userPos);

    const usdcBefore = await tokenBalance(provider, userUsdcAta);

    await program.methods
      .withdraw(pos.lpTokens, new BN(0))
      .accounts({
        adapterState,
        userPosition:     userPos,
        userTokenAccount: userUsdcAta,
        adapterVault,
        jlpPoolInfo:      jlpPool.publicKey,
        jupiterProgram,
        user:             user.publicKey,
        tokenProgram:     anchor.utils.token.TOKEN_PROGRAM_ID,
      })
      .signers([user])
      .rpc();

    const usdcAfter = await tokenBalance(provider, userUsdcAta);
    assert.isTrue(usdcAfter > usdcBefore, "USDC returned on withdrawal");

    const posAfter = await program.account.userPosition.fetch(userPos);
    assert.ok(posAfter.lpTokens.eqn(0), "LP tokens should be zero after full withdrawal");
  });

  it("rejects zero deposit", async () => {
    const [userPos] = deriveUserPositionAdapter("jupiter_user_pos", user.publicKey, JUPITER_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .deposit(new BN(0), new BN(0))
        .accounts({
          adapterState,
          userPosition:     userPos,
          userTokenAccount: userUsdcAta,
          adapterVault,
          lpMint,
          jlpPoolInfo:      jlpPool.publicKey,
          jupiterProgram,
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
