import { Contract, Keypair, SorobanRpc, TransactionBuilder, BASE_FEE, nativeToScVal, scValToNative, xdr } from "@stellar/stellar-sdk";
import { DeploySettings, GovernorEntry, FactoryConfig, VoteType } from "./types";
import { getRpcUrl, getNetworkPassphrase } from "./network";

export type { GovernorEntry, DeploySettings } from "./types";

export class FactoryClient {
  private readonly server: SorobanRpc.Server;
  private readonly contract: Contract;
  private readonly networkPassphrase: string;

  constructor(config: FactoryConfig) {
    const rpcUrl = getRpcUrl(config.network, config.rpcUrl);
    this.server = new SorobanRpc.Server(rpcUrl, { allowHttp: false });
    this.contract = new Contract(config.factoryAddress);
    this.networkPassphrase = getNetworkPassphrase(config.network);
  }

  async getGovernorCount(): Promise<bigint> {
    const result = await this.server.simulateTransaction(
      new TransactionBuilder(
        await this.server.getAccount(this.contract.contractId()),
        { fee: BASE_FEE, networkPassphrase: this.networkPassphrase },
      )
        .addOperation(this.contract.call("governor_count"))
        .setTimeout(30)
        .build(),
    );

    if (SorobanRpc.Api.isSimulationError(result)) return 0n;
    const raw = (result as SorobanRpc.Api.SimulateTransactionSuccessResponse)
      .result?.retval;
    return raw ? BigInt(scValToNative(raw)) : 0n;
  }

  async estimateDeployCost(): Promise<bigint> {
    const result = await this.server.simulateTransaction(
      new TransactionBuilder(
        await this.server.getAccount(this.contract.contractId()),
        { fee: BASE_FEE, networkPassphrase: this.networkPassphrase },
      )
        .addOperation(this.contract.call("estimate_deploy_cost"))
        .setTimeout(30)
        .build(),
    );

    if (SorobanRpc.Api.isSimulationError(result)) {
      throw new Error("Simulation error estimating deploy cost");
    }

    const raw = (result as SorobanRpc.Api.SimulateTransactionSuccessResponse)
      .result?.retval;
    if (!raw) {
      throw new Error("No return value when estimating deploy cost");
    }

    return BigInt(scValToNative(raw));
  }

  async getGovernor(id: bigint): Promise<GovernorEntry> {
    const result = await this.server.simulateTransaction(
      new TransactionBuilder(
        await this.server.getAccount(this.contract.contractId()),
        { fee: BASE_FEE, networkPassphrase: this.networkPassphrase },
      )
        .addOperation(
          this.contract.call("get_governor", nativeToScVal(id, { type: "u64" })),
        )
        .setTimeout(30)
        .build(),
    );

    if (SorobanRpc.Api.isSimulationError(result)) {
      throw new Error(`Simulation error fetching governor ${id}`);
    }

    const raw = (result as SorobanRpc.Api.SimulateTransactionSuccessResponse)
      .result?.retval;
    if (!raw) {
      throw new Error(`No return value when fetching governor ${id}`);
    }

    return scValToNative(raw) as GovernorEntry;
  }

  async getAllGovernors(opts?: {
    limit?: number;
    offset?: number;
  }): Promise<GovernorEntry[]> {
    const count = await this.getGovernorCount();
    if (count === 0n) return [];

    const offset = opts?.offset != null && opts.offset > 0 ? BigInt(opts.offset) : 0n;
    if (offset >= count) return [];

    const limit = opts?.limit != null && opts.limit > 0 ? BigInt(opts.limit) : count - offset;
    const end = offset + limit;
    const maxId = count < end ? count : end;

    const entries: GovernorEntry[] = [];
    const pageSize = 50n;

    for (let start = offset + 1n; start <= maxId; start += pageSize) {
      const pageEnd = start + pageSize - 1n;
      const batchEnd = pageEnd < maxId ? pageEnd : maxId;
      const page = await Promise.all(
        Array.from({ length: Number(batchEnd - start + 1n) }, (_, index) => {
          const id = start + BigInt(index);
          return this.getGovernor(id);
        }),
      );
      entries.push(...page);
    }

    return entries;
  }

  /**
   * Deploy a new governor registry entry using the factory contract.
   * Returns the newly assigned governor ID.
   */
  async deploy(signer: Keypair, token: string, settings: DeploySettings): Promise<bigint> {
    const account = await this.server.getAccount(signer.publicKey());
    // The contract takes a single `DeploySettings` struct (Soroban limits
    // functions to 10 arguments). Map keys are the snake_case field names.
    const settingsScVal = xdr.ScVal.scvMap([
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("execution_window"),
        val: nativeToScVal(settings.executionWindow ?? 1_209_600n, { type: "u64" }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("guardian"),
        val: nativeToScVal(settings.guardian, { type: "address" }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("proposal_grace_period"),
        val: nativeToScVal(settings.proposalGracePeriod, { type: "u32" }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("proposal_threshold"),
        val: nativeToScVal(settings.proposalThreshold, { type: "i128" }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("quorum_numerator"),
        val: nativeToScVal(settings.quorumNumerator, { type: "u32" }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("timelock_delay"),
        val: nativeToScVal(settings.timelockDelay, { type: "u64" }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("treasury_owners"),
        val: settings.treasuryOwners
          ? xdr.ScVal.scvVec(
              settings.treasuryOwners.map((owner) =>
                nativeToScVal(owner, { type: "address" }),
              ),
            )
          : xdr.ScVal.scvVoid(),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("treasury_threshold"),
        val:
          settings.treasuryThreshold != null
            ? nativeToScVal(settings.treasuryThreshold, { type: "u32" })
            : xdr.ScVal.scvVoid(),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("vote_type"),
        val: nativeToScVal(this.voteTypeToUint(settings.voteType), { type: "u32" }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("voting_delay"),
        val: nativeToScVal(settings.votingDelay, { type: "u32" }),
      }),
      new xdr.ScMapEntry({
        key: xdr.ScVal.scvSymbol("voting_period"),
        val: nativeToScVal(settings.votingPeriod, { type: "u32" }),
      }),
    ]);
    const tx = new TransactionBuilder(account, {
      fee: BASE_FEE,
      networkPassphrase: this.networkPassphrase,
    })
      .addOperation(
        this.contract.call(
          "deploy",
          nativeToScVal(signer.publicKey(), { type: "address" }),
          nativeToScVal(token, { type: "address" }),
          settingsScVal,
        ),
      )
      .setTimeout(30)
      .build();

    const prepared = await this.server.prepareTransaction(tx);
    prepared.sign(signer);
    const result = await this.server.sendTransaction(prepared);
    if ((result as any).status === "ERROR") {
      throw new Error("Deploy transaction failed");
    }

    const confirmed = await this.pollForConfirmation((result as any).hash);
    const raw = confirmed.returnValue;
    if (!raw) {
      throw new Error("No return value from confirmed deploy transaction");
    }

    return BigInt(scValToNative(raw));
  }

  private async pollForConfirmation(
    hash: string,
    retries = 10,
    delayMs = 2000,
  ): Promise<SorobanRpc.Api.GetSuccessfulTransactionResponse> {
    for (let i = 0; i < retries; i += 1) {
      await new Promise((resolve) => setTimeout(resolve, delayMs));
      const status = await this.server.getTransaction(hash);
      if (status.status === SorobanRpc.Api.GetTransactionStatus.SUCCESS) {
        return status as SorobanRpc.Api.GetSuccessfulTransactionResponse;
      }
      if (status.status === SorobanRpc.Api.GetTransactionStatus.FAILED) {
        throw new Error(`Transaction failed: ${hash}`);
      }
    }
    throw new Error(`Transaction not confirmed after ${retries} retries`);
  }

  private voteTypeToUint(voteType: VoteType): number {
    switch (voteType) {
      case VoteType.Simple:
        return 0;
      case VoteType.Extended:
        return 1;
      case VoteType.Quadratic:
        return 2;
      default:
        return 1;
    }
  }
}
