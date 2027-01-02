//! ST 2042-1:2012 core profiles, sections 13.4 and A.4, Annex B.
use super::*;
use transform::Band;

// Table B.1, change of the probability of zero.
const CHANGE:[u32;256] = [
    0,2,5,8,11,15,20,24,29,35,41,47,53,
    60,67,74,82,89,97,106,114,123,132,141,150,160,
    170,180,190,201,211,222,233,244,256,267,279,291,303,
    315,327,340,353,366,379,392,405,419,433,447,461,475,
    489,504,518,533,548,563,578,593,609,624,640,656,672,
    688,705,721,738,754,771,788,805,822,840,857,875,892,
    910,928,946,964,983,1001,1020,1038,1057,1076,1095,1114,1133,
    1153,1172,1192,1211,1231,1251,1271,1291,1311,1332,1352,1373,1393,
    1414,1435,1456,1477,1498,1520,1541,1562,1584,1606,1628,1649,1671,
    1694,1716,1738,1760,1783,1806,1828,1851,1874,1897,1920,1935,1942,
    1949,1955,1961,1968,1974,1980,1985,1991,1996,2001,2006,2011,2016,
    2021,2025,2029,2033,2037,2040,2044,2047,2050,2053,2056,2058,2061,
    2063,2065,2066,2068,2069,2070,2071,2072,2072,2072,2072,2072,2072,
    2071,2070,2069,2068,2066,2065,2063,2060,2058,2055,2052,2049,2045,
    2042,2038,2033,2029,2024,2019,2013,2008,2002,1996,1989,1982,1975,
    1968,1960,1952,1943,1934,1925,1916,1906,1896,1885,1874,1863,1851,
    1839,1827,1814,1800,1786,1772,1757,1742,1727,1710,1694,1676,1659,
    1640,1622,1602,1582,1561,1540,1518,1495,1471,1447,1422,1396,1369,
    1341,1312,1282,1251,1219,1186,1151,1114,1077,1037,995,952,906,
    857,805,750,690,625,553,471,376,255,
];

struct Model { zero:[u32;22],width:u32 }
impl Model {
    fn new() -> Self { Self { zero:[32768;22],width:65535 } }
    fn split(&self,label:usize) -> u32 { (self.width*self.zero[label])>>16 }
    fn narrow(&mut self,label:usize,one:bool,cut:u32) {
        let p = &mut self.zero[label];
        let address = (*p>>8) as usize;
        if one {
            self.width-=cut;
            *p-=CHANGE[address];
        } else {
            self.width = cut;
            *p+=CHANGE[255-address];
        }
    }
}

struct Context { first:usize,follow:usize,data:usize,sign:usize }
const OFFSET:Context = Context { first:18,follow:18,data:19,sign:20 };
impl Context {
    fn label(&self,depth:usize) -> usize {
        if depth==0 { self.first }
        else if self.follow==18 {18}
        else { self.follow+depth.min(5)-1 }
    }
}

// Table 13.1. Only parent significance, local significance and
// directional sign are needed from the preceding coefficients.
fn context(p:&Plane,j:usize,b:Band,x:usize,y:usize) -> Context {
    let parent = b.level>=2 && p.data[p.bands[j-3].at(x/2,y/2)]!=0;
    let left = if x>0 { p.data[b.at(x-1,y)] } else { 0 };
    let above = if y>0 { p.data[b.at(x,y-1)] } else { 0 };
    let any = left!=0 || above!=0 || x>0 && y>0 && p.data[b.at(x-1,y-1)]!=0;
    let sign = match b.kind { 1=>above,2=>left,_=>0 }.signum();
    Context { first:2*usize::from(parent)+usize::from(any),follow:if parent {9} else {4},
        data:14,sign:(16+sign) as usize }
}

struct Reader<'a> { src:Input<'a>,model:Model,arith:bool,point:u32 }
impl<'a> Reader<'a> {
    fn new(mut src:Input<'a>,arith:bool) -> R<Self> {
        let point = if arith { src.literal(16)? as u32 } else { 0 };
        Ok(Self {src,model:Model::new(),arith,point})
    }
    fn bit(&mut self,label:usize) -> R<bool> {
        if !self.arith { return self.src.flag(); }
        // A position relative to the lower endpoint is unchanged
        // by the common translation in a straddling interval.
        let cut = self.model.split(label);
        let one = self.point>=cut;
        if one { self.point-=cut; }
        self.model.narrow(label,one,cut);
        if self.model.width==0 { return Err(bad("empty VC-2 arithmetic interval")); }
        while self.model.width<=16384 {
            self.model.width*=2;
            self.point = (self.point*2+u32::from(self.src.flag()?))&65535;
        }
        Ok(one)
    }
    fn value(&mut self,c:Context) -> R<i32> {
        if !self.arith { return self.src.signed(); }
        let mut n = 1i64;
        for depth in 0..=31 {
            if self.bit(c.label(depth))? {
                let m = i32::try_from(n-1).map_err(|_| bad("VC-2 arithmetic value overflow"))?;
                return Ok(if m!=0 && self.bit(c.sign)? { -m } else { m });
            }
            n = 2*n+i64::from(self.bit(c.data)?);
        }
        Err(bad("excessive VC-2 arithmetic code"))
    }
}

struct Writer { bits:Output,model:Model,arith:bool,low:u32,pending:usize }
impl Writer {
    fn new(arith:bool) -> Self {
        Self { bits:Output::default(),model:Model::new(),arith,low:0,pending:0 }
    }
    fn emit(&mut self,bit:bool) {
        self.bits.bit(bit);
        for _ in 0..self.pending { self.bits.bit(!bit); }
        self.pending = 0;
    }
    fn bit(&mut self,label:usize,one:bool) {
        if !self.arith { self.bits.bit(one); return; }
        let cut = self.model.split(label);
        if one { self.low+=cut; }
        self.model.narrow(label,one,cut);
        while self.model.width<=16384 {
            if self.low<32768 && self.low+self.model.width>32768 {
                self.low-=16384;
                self.pending+=1;
            } else { self.emit(self.low>=32768); }
            self.low = (2*self.low)&65535;
            self.model.width*=2;
        }
    }
    fn value(&mut self,c:Context,x:i32) {
        if !self.arith { self.bits.signed(x); return; }
        let n = x.unsigned_abs()+1;
        let depth = n.ilog2() as usize;
        for d in 0..depth {
            self.bit(c.label(d),false);
            self.bit(c.data,n&(1<<(depth-d-1))!=0);
        }
        self.bit(c.label(depth),true);
        if x!=0 { self.bit(c.sign,x<0); }
    }
    fn finish(mut self) -> Vec<u8> {
        if self.arith {
            // Select the midpoint of the surviving interval. Subsequent
            // padding can no longer affect the choice of any symbol.
            let center = self.low+self.model.width/2;
            self.emit(center>=32768);
            self.bits.put(15,center as usize);
        }
        self.bits.data
    }
}

pub(super) fn decode(r:&mut Input<'_>,profile:Profile,p:&mut Params,planes:&mut [Plane;3]) -> R<()> {
    for plane in planes {
        for (j,&b) in plane.bands.iter().enumerate() {
            let length = r.uint()?;
            if length==0 {
                r.align()?;
                p.quantizers.push(0);
                continue;
            }
            let mut index = u8::try_from(r.uint()?).map_err(|_| no("VC-2 subband quantizer above 255"))?;
            p.quantizers.push(index);
            r.align()?;
            if length>r.left()/8 { return Err(bad("short VC-2 core subband")); }
            let mut reader = Reader::new(r.take(length*8)?,profile==Profile::Main)?;
            let grid = p.blocks[b.level];
            for y in 0..grid.1 {
                for x in 0..grid.0 {
                    if grid!=(1,1) && reader.bit(21)? { continue; }
                    if p.differential {
                        index = u8::try_from(i64::from(index)+i64::from(reader.value(OFFSET)?))
                            .map_err(|_| bad("invalid VC-2 codeblock quantizer"))?;
                    }
                    let q = Quant::new(index);
                    let [left,top,right,bottom] = b.rect(grid,x,y);
                    for row in top..bottom {
                        for col in left..right {
                            let v = reader.value(context(plane,j,b,col,row))?;
                            plane.data[b.at(col,row)] = q.decode(v)?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn encode(cfg:&Config,p:&Params,planes:&mut [Plane;3]) -> R<Vec<u8>> {
    let mut out = Output::default();
    for plane in planes {
        for (j,&b) in plane.bands.iter().enumerate() {
            let mut writer = Writer::new(cfg.profile==Profile::Main);
            let mut nonzero = false;
            let grid = p.blocks[b.level];
            let mut index = cfg.quantizer;
            for y in 0..grid.1 {
                for x in 0..grid.0 {
                    let [left,top,right,bottom] = b.rect(grid,x,y);
                    // Use a finer step for high-activity blocks when
                    // differential control is requested. Preserve Q0.
                    let activity = (top..bottom).any(|row| (left..right).any(|col|
                        plane.data[b.at(col,row)].unsigned_abs()>32));
                    let next = if p.differential && j!=0 && activity { cfg.quantizer.saturating_sub(2) } else { cfg.quantizer };
                    let q = Quant::new(next);
                    let mut coded = false;
                    for row in top..bottom {
                        for col in left..right {
                            let v = &mut plane.data[b.at(col,row)];
                            *v = q.encode(*v)?;
                            coded |= *v!=0;
                        }
                    }
                    if grid!=(1,1) { writer.bit(21,!coded); }
                    if !coded { continue; }
                    nonzero = true;
                    if p.differential { writer.value(OFFSET,i32::from(next)-i32::from(index)); }
                    index = next;
                    for row in top..bottom {
                        for col in left..right {
                            let ctx = context(plane,j,b,col,row);
                            writer.value(ctx,plane.data[b.at(col,row)]);
                        }
                    }
                }
            }
            if nonzero {
                let bytes = writer.finish();
                out.uint(bytes.len());
                out.uint(cfg.quantizer as usize);
                out.extend(&bytes);
            } else {
                out.uint(0);
                out.align();
            }
            if out.data.len()>MAX_UNIT { return Err(no("VC-2 core picture exceeds byte budget")); }
        }
    }
    Ok(out.data)
}
