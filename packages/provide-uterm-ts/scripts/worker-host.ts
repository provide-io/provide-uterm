//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import {createInterface} from "node:readline";
import {startWorker} from "../src/worker/index.ts";

const [socketPath,...argv]=process.argv.slice(2);
if(!socketPath||!argv.length)throw new Error("expected SOCKET PROGRAM [ARG...]");
const emit=(data:Record<string,unknown>)=>process.stdout.write(`${JSON.stringify(data)}\n`);
const worker=await startWorker({id:"outside",socketPath,argv});
worker.onAttachmentChange(attached=>emit({event:"attach",attached}));
const lines=createInterface({input:process.stdin});
lines.on("line",command=>{
  switch(command){
    case "snapshot":{
      const {screen,cursor,cols,rows,screen_hash}=worker.snapshot();
      emit({event:"snapshot",screen,cursor,cols,rows,screen_hash});
      break;
    }
    case "send":worker.send("H");break;
    case "prompt":void worker.prompt("Choose?",10000).then(key=>emit({event:"key",key}));break;
    case "stop":worker.send("Q");break;
    default:throw new Error("unrecognized command");
  }
});
lines.once("close",()=>void worker.shutdown());
emit({event:"ready"});
await worker.done;
lines.close();
process.stdin.pause();
emit({event:"exit",code:worker.exitCode});
