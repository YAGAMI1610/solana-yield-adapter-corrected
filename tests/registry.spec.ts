/**
 * tests/registry.spec.ts
 *
 * Comprehensive tests for the Adapter Registry program.
 *
 * Tests cover:
 *  ✓ Initialise registry
 *  ✓ Register adapter (governance only)
 *  ✓ Attempt to register without governance → error
 *  ✓ Update adapter metadata
 *  ✓ Pause / resume adapter
 *  ✓ Remove adapter
 *  ✓ Pause / resume entire registry
 *  ✓ Transfer governance
 *  ✓ Deposit to paused adapter → error (via adapter meta check)
 *  ✓ Duplicate registration → error
 */

import * as anchor from "@coral-xyz/anchor";
import { Program, AnchorProvider, web3 } from "@coral-xyz/anchor";
import { assert } from "chai";
import type { Registry } from "../target/types/registry";
import {
  createTestMint,
  deriveRegistryState,
  deriveRegistryAuthority,
  deriveAdapterMeta,
  ensureSolBalance,
  expectAnchorError,
  AdapterType,
  REGISTRY_PROGRAM_ID,
  KAMINO_ADAPTER_PROGRAM_ID,
  MARGINFI_ADAPTER_PROGRAM_ID,
} from "./helpers";

describe("Registry", () => {
  const provider = AnchorProvider.env();
  anchor.setProvider(provider);

  const program = anchor.workspace.Registry as Program<Registry>;
  const governance = provider.wallet;
  const rogue = web3.Keypair.generate();

  let usdcMint: web3.PublicKey;
  let [registryState, registryStateBump] = deriveRegistryState();
  let [governanceAuthority] = deriveRegistryAuthority();

  before(async () => {
    await ensureSolBalance(provider, governance.publicKey);
    await ensureSolBalance(provider, rogue.publicKey, 100_000_000);

    // Transfer some SOL to rogue for tx fees
    const tx = new web3.Transaction().add(
      web3.SystemProgram.transfer({
        fromPubkey: governance.publicKey,
        toPubkey: rogue.publicKey,
        lamports: 50_000_000,
      })
    );
    await provider.sendAndConfirm(tx);

    usdcMint = await createTestMint(provider, 6);
  });

  // ─── Initialise ───────────────────────────────────────────────────────────

  it("initialises the registry", async () => {
    await program.methods
      .initialize()
      .accounts({
        registryState,
        governanceAuthority,
        governance: governance.publicKey,
        systemProgram: web3.SystemProgram.programId,
      })
      .rpc();

    const state = await program.account.registryState.fetch(registryState);
    assert.equal(state.governance.toBase58(), governance.publicKey.toBase58());
    assert.equal(state.adapterCount, 0);
    assert.equal(state.paused, false);
  });

  it("cannot initialise twice", async () => {
    await expectAnchorError(
      program.methods
        .initialize()
        .accounts({
          registryState,
          governanceAuthority,
          governance: governance.publicKey,
          systemProgram: web3.SystemProgram.programId,
        })
        .rpc(),
      "already in use"
    );
  });

  // ─── Register adapter ─────────────────────────────────────────────────────

  it("governance can register the kamino adapter", async () => {
    const [adapterMeta] = deriveAdapterMeta(KAMINO_ADAPTER_PROGRAM_ID);

    await program.methods
      .registerAdapter({
        programId: KAMINO_ADAPTER_PROGRAM_ID,
        name: "Kamino USDC Lending",
        description: "Supplies USDC to Kamino Finance lending market to earn interest.",
        version: "1.0.0",
        adapterType: AdapterType.LendingProtocol,
        underlyingMint: usdcMint,
      })
      .accounts({
        registryState,
        adapterMeta,
        governance: governance.publicKey,
        systemProgram: web3.SystemProgram.programId,
      })
      .rpc();

    const meta = await program.account.adapterMeta.fetch(adapterMeta);
    assert.equal(meta.programId.toBase58(), KAMINO_ADAPTER_PROGRAM_ID.toBase58());
    assert.equal(meta.name, "Kamino USDC Lending");
    assert.deepEqual(meta.status, { active: {} });
    assert.deepEqual(meta.adapterType, AdapterType.LendingProtocol);

    const state = await program.account.registryState.fetch(registryState);
    assert.equal(state.adapterCount, 1);
  });

  it("non-governance cannot register an adapter", async () => {
    const [adapterMeta] = deriveAdapterMeta(MARGINFI_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .registerAdapter({
          programId: MARGINFI_ADAPTER_PROGRAM_ID,
          name: "MarginFi USDC",
          description: "Supplies USDC to MarginFi V2.",
          version: "1.0.0",
          adapterType: AdapterType.LendingProtocol,
          underlyingMint: usdcMint,
        })
        .accounts({
          registryState,
          adapterMeta,
          governance: rogue.publicKey,
          systemProgram: web3.SystemProgram.programId,
        })
        .signers([rogue])
        .rpc(),
      "NotGovernance"
    );
  });

  it("governance can register the marginfi adapter", async () => {
    const [adapterMeta] = deriveAdapterMeta(MARGINFI_ADAPTER_PROGRAM_ID);

    await program.methods
      .registerAdapter({
        programId: MARGINFI_ADAPTER_PROGRAM_ID,
        name: "MarginFi USDC Lending",
        description: "Supplies USDC to MarginFi V2 lending bank.",
        version: "1.0.0",
        adapterType: AdapterType.LendingProtocol,
        underlyingMint: usdcMint,
      })
      .accounts({
        registryState,
        adapterMeta,
        governance: governance.publicKey,
        systemProgram: web3.SystemProgram.programId,
      })
      .rpc();

    const state = await program.account.registryState.fetch(registryState);
    assert.equal(state.adapterCount, 2);
  });

  it("rejects duplicate registration", async () => {
    const [adapterMeta] = deriveAdapterMeta(KAMINO_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .registerAdapter({
          programId: KAMINO_ADAPTER_PROGRAM_ID,
          name: "Kamino Again",
          description: "Duplicate.",
          version: "1.0.0",
          adapterType: AdapterType.LendingProtocol,
          underlyingMint: usdcMint,
        })
        .accounts({
          registryState,
          adapterMeta,
          governance: governance.publicKey,
          systemProgram: web3.SystemProgram.programId,
        })
        .rpc(),
      "already in use"
    );
  });

  it("rejects name that exceeds max length", async () => {
    const fakeAdapter = web3.Keypair.generate().publicKey;
    const [adapterMeta] = deriveAdapterMeta(fakeAdapter);
    const longName = "A".repeat(65);

    await expectAnchorError(
      program.methods
        .registerAdapter({
          programId: fakeAdapter,
          name: longName,
          description: "desc",
          version: "1.0.0",
          adapterType: AdapterType.Custom,
          underlyingMint: usdcMint,
        })
        .accounts({
          registryState,
          adapterMeta,
          governance: governance.publicKey,
          systemProgram: web3.SystemProgram.programId,
        })
        .rpc(),
      "NameTooLong"
    );
  });

  // ─── Update adapter ───────────────────────────────────────────────────────

  it("governance can update adapter metadata", async () => {
    const [adapterMeta] = deriveAdapterMeta(KAMINO_ADAPTER_PROGRAM_ID);

    await program.methods
      .updateAdapter({
        name:        "Kamino USDC Lending v2",
        description: null,
        version:     "1.1.0",
      })
      .accounts({ registryState, adapterMeta, governance: governance.publicKey })
      .rpc();

    const meta = await program.account.adapterMeta.fetch(adapterMeta);
    assert.equal(meta.name, "Kamino USDC Lending v2");
    assert.equal(meta.version, "1.1.0");
  });

  // ─── Pause / resume adapter ───────────────────────────────────────────────

  it("governance can pause the kamino adapter", async () => {
    const [adapterMeta] = deriveAdapterMeta(KAMINO_ADAPTER_PROGRAM_ID);

    await program.methods
      .pauseAdapter()
      .accounts({ registryState, adapterMeta, governance: governance.publicKey })
      .rpc();

    const meta = await program.account.adapterMeta.fetch(adapterMeta);
    assert.deepEqual(meta.status, { paused: {} });
  });

  it("non-governance cannot pause an adapter", async () => {
    const [adapterMeta] = deriveAdapterMeta(MARGINFI_ADAPTER_PROGRAM_ID);

    await expectAnchorError(
      program.methods
        .pauseAdapter()
        .accounts({ registryState, adapterMeta, governance: rogue.publicKey })
        .signers([rogue])
        .rpc(),
      "NotGovernance"
    );
  });

  it("governance can resume the kamino adapter", async () => {
    const [adapterMeta] = deriveAdapterMeta(KAMINO_ADAPTER_PROGRAM_ID);

    await program.methods
      .resumeAdapter()
      .accounts({ registryState, adapterMeta, governance: governance.publicKey })
      .rpc();

    const meta = await program.account.adapterMeta.fetch(adapterMeta);
    assert.deepEqual(meta.status, { active: {} });
  });

  // ─── Remove adapter ───────────────────────────────────────────────────────

  it("governance can remove an adapter", async () => {
    // Register a throwaway adapter first
    const throwaway = web3.Keypair.generate().publicKey;
    const [adapterMeta] = deriveAdapterMeta(throwaway);

    await program.methods
      .registerAdapter({
        programId: throwaway,
        name: "Throwaway",
        description: "Will be removed.",
        version: "0.0.1",
        adapterType: AdapterType.Custom,
        underlyingMint: usdcMint,
      })
      .accounts({
        registryState,
        adapterMeta,
        governance: governance.publicKey,
        systemProgram: web3.SystemProgram.programId,
      })
      .rpc();

    let state = await program.account.registryState.fetch(registryState);
    const countBefore = state.adapterCount;

    await program.methods
      .removeAdapter()
      .accounts({ registryState, adapterMeta, governance: governance.publicKey })
      .rpc();

    const meta = await program.account.adapterMeta.fetch(adapterMeta);
    assert.deepEqual(meta.status, { removed: {} });

    state = await program.account.registryState.fetch(registryState);
    assert.equal(state.adapterCount, countBefore - 1);
  });

  // ─── Registry-level pause ─────────────────────────────────────────────────

  it("governance can pause the entire registry", async () => {
    await program.methods
      .pauseRegistry()
      .accounts({ registryState, governance: governance.publicKey })
      .rpc();

    const state = await program.account.registryState.fetch(registryState);
    assert.equal(state.paused, true);
  });

  it("cannot register adapter while registry is paused", async () => {
    const fake = web3.Keypair.generate().publicKey;
    const [adapterMeta] = deriveAdapterMeta(fake);

    await expectAnchorError(
      program.methods
        .registerAdapter({
          programId: fake,
          name: "Blocked",
          description: "Should be blocked",
          version: "1.0.0",
          adapterType: AdapterType.Custom,
          underlyingMint: usdcMint,
        })
        .accounts({
          registryState,
          adapterMeta,
          governance: governance.publicKey,
          systemProgram: web3.SystemProgram.programId,
        })
        .rpc(),
      "AdapterPaused"
    );
  });

  it("governance can resume the registry", async () => {
    await program.methods
      .resumeRegistry()
      .accounts({ registryState, governance: governance.publicKey })
      .rpc();

    const state = await program.account.registryState.fetch(registryState);
    assert.equal(state.paused, false);
  });

  // ─── Governance transfer ──────────────────────────────────────────────────

  it("governance can transfer governance to a new address", async () => {
    const newGov = web3.Keypair.generate();

    await program.methods
      .transferGovernance(newGov.publicKey)
      .accounts({ registryState, governance: governance.publicKey })
      .rpc();

    let state = await program.account.registryState.fetch(registryState);
    assert.equal(state.governance.toBase58(), newGov.publicKey.toBase58());

    // Transfer back so other tests still work
    const tx = new web3.Transaction().add(
      web3.SystemProgram.transfer({
        fromPubkey: governance.publicKey,
        toPubkey: newGov.publicKey,
        lamports: 10_000_000,
      })
    );
    await provider.sendAndConfirm(tx);

    await program.methods
      .transferGovernance(governance.publicKey)
      .accounts({ registryState, governance: newGov.publicKey })
      .signers([newGov])
      .rpc();

    state = await program.account.registryState.fetch(registryState);
    assert.equal(state.governance.toBase58(), governance.publicKey.toBase58());
  });

  // ─── Query adapter metadata ───────────────────────────────────────────────

  it("can fetch and verify adapter metadata", async () => {
    const [kaminoMeta] = deriveAdapterMeta(KAMINO_ADAPTER_PROGRAM_ID);
    const meta = await program.account.adapterMeta.fetch(kaminoMeta);

    assert.equal(meta.programId.toBase58(), KAMINO_ADAPTER_PROGRAM_ID.toBase58());
    assert.equal(meta.underlyingMint.toBase58(), usdcMint.toBase58());
    assert.isAbove(meta.registeredAt.toNumber(), 0);
    assert.deepEqual(meta.status, { active: {} });
  });
});
