// SPDX-License-Identifier: MIT
import {chromium} from 'playwright-core';
import {chromiumRenderOptions,findChromiumPath} from '../../chromium-path.mjs';
const browser=await chromium.launch({...chromiumRenderOptions(),executablePath:findChromiumPath()});try{
 const page=await browser.newPage(); console.log(browser.version(),await page.evaluate(()=>{
 const c=document.createElement('canvas'); c.width=100;c.height=100;const g=c.getContext('2d',{willReadFrequently:true});
 const check=(scale,delta,method,size,rot=0)=>{
  const rows=[];
  for(let i=0;i<=64;i++){
   g.setTransform(1,0,0,1,0,0);g.clearRect(0,0,100,100);g.setTransform(scale,0,0,scale,25+delta,55);g.rotate(rot);
   g.font=size+'px Arial';g[method]('R',i/(64*scale),0);
   const bytes=g.getImageData(0,0,100,100).data;
   let sum=0,mass=0;
   for(let j=3;j<bytes.length;j+=4){sum+=bytes[j];mass+=bytes[j]*((j>>2)%100);}
   const v=sum+'-'+mass;if(rows.at(-1)?.v!==v)rows.push({i,v});
  }
  return rows.map(s=>s.i);
 };
 return {fill:check(1,0,'fillText',24),large:check(1,0,'fillText',48),translated:check(1,0.125,'fillText',24),scaled:check(2,0,'fillText',24),stroke:check(1,0,'strokeText',24),rotated:check(1,0,'fillText',24,0.1)};
 }));}finally{await browser.close()}
